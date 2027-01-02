// SPDX-License-Identifier: MIT OR Apache-2.0

//! Multi-chapter W3C / Vivliostyle Web Publication Manifest (`publication.json`) concatenation.
//!
//! Combines multiple chapter HTML files listed in `readingOrder` together with shared CSS
//! resources into a single unified [`crate::layout::FragmentTree`] and PDF with continuous page
//! numbering, cross-chapter anchors, unified outlines, and per-chapter named pages.

use serde::{Deserialize, Deserializer, Serialize};

use crate::TypesetError;

/// Maximum file size (bytes) accepted when inlining local images into HTML.
pub const MAX_LOCAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;

const MAX_CSS_IMPORT_DEPTH: usize = 8;

fn deserialize_rel<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RelField {
        Null,
        One(String),
        Many(Vec<String>),
    }

    match Option::<RelField>::deserialize(deserializer)? {
        None | Some(RelField::Null) => Ok(Vec::new()),
        Some(RelField::One(s)) => Ok(vec![s]),
        Some(RelField::Many(v)) => Ok(v),
    }
}

/// Link entry inside a W3C / Vivliostyle Web Publication Manifest (`publication.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPubLink {
    /// Relative resource or chapter URL.
    pub url: String,
    /// Optional display title (`name` in W3C WebPub / Schema.org).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional link relation(s), normalized from either a JSON string or string array.
    #[serde(default, deserialize_with = "deserialize_rel")]
    pub rel: Vec<String>,
    /// Optional page break hint before this chapter (`"recto"`, `"verso"`, `"page"`, `"auto"`).
    #[serde(default, rename = "pageBreakBefore")]
    pub page_break_before: Option<String>,
}

/// Optional `"sorane:prepress"` metadata block emitted by `sorane-mark` in `publication.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebPubPrepress {
    /// CSS `@page` bleed width (e.g. `"3mm"`, `"8.5pt"`).
    pub bleed: Option<String>,
    /// CSS `@page` printer marks (`"none"`, `"crop"`, `"cross"`, `"crop cross"`, `"cross crop"`).
    pub marks: Option<String>,
    /// Print mark geometry style (`"western"` or `"japanese"`).
    pub marks_style: Option<String>,
    /// Sheetfed imposition mode (`"none"`, `"spread"`, `"booklet"`).
    pub imposition: Option<String>,
    /// Physical binding side (`"left"` or `"right"`).
    pub binding: Option<String>,
    /// Pages per signature for booklet imposition (折り丁).
    pub signature_pages: Option<u16>,
    /// Emit stepped spine collation marks (背丁).
    #[serde(default)]
    pub collation_marks: bool,
    /// Emit print color bars.
    #[serde(default)]
    pub color_bars: bool,
    /// Emit page info slug outside `/BleedBox`.
    #[serde(default)]
    pub page_info: bool,
    /// Target PDF conformance standard (`"pdfa-2b"`, `"pdfx-4"`, etc.).
    pub pdf_standard: Option<String>,
    /// Path or identifier of CMYK ICC OutputIntent profile.
    pub cmyk_profile: Option<String>,
    /// OutputIntent condition identifier string.
    pub output_intent_name: Option<String>,
    /// Convert sRGB paints to CMYK via the ICC CMM.
    #[serde(default)]
    pub convert_rgb_to_cmyk: bool,
    /// Optional override for automatic K100% black text overprint.
    #[serde(default)]
    pub overprint_black_text: Option<bool>,
}

fn sanitize_manifest_bleed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return None;
    }
    if trimmed == "0" {
        return Some("0".to_owned());
    }
    let unit_start = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .filter(|&idx| idx > 0)?;
    let (num, unit) = trimmed.split_at(unit_start);
    if num.starts_with('.') || num.ends_with('.') || num.matches('.').count() > 1 {
        return None;
    }
    let norm_unit = if unit.eq_ignore_ascii_case("q") {
        "Q"
    } else {
        match unit.to_ascii_lowercase().as_str() {
            "mm" => "mm",
            "cm" => "cm",
            "in" => "in",
            "pt" => "pt",
            "pc" => "pc",
            "px" => "px",
            _ => return None,
        }
    };
    Some(format!("{num}{norm_unit}"))
}

fn sanitize_manifest_marks(raw: &str) -> Option<String> {
    let normalized = raw
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    match normalized.as_str() {
        "none" | "crop" | "cross" | "crop cross" | "cross crop" => Some(normalized),
        _ => None,
    }
}

impl WebPubPrepress {
    /// Emit a strictly sanitized default `@page { bleed: ...; marks: ...; }` stylesheet snippet.
    pub fn to_page_css(&self) -> Option<String> {
        let mut decls = Vec::new();
        if let Some(bleed) = self.bleed.as_deref().and_then(sanitize_manifest_bleed) {
            decls.push(format!("bleed: {bleed};"));
        }
        if let Some(marks) = self.marks.as_deref().and_then(sanitize_manifest_marks) {
            decls.push(format!("marks: {marks};"));
        }
        (!decls.is_empty()).then(|| format!("@page {{ {} }}\n", decls.join(" ")))
    }

    /// Apply manifest prepress defaults onto `prepress` and `pdf_options` without overriding
    /// explicit caller/CLI settings.
    pub fn apply_defaults(
        &self,
        prepress: &mut crate::pdf::PrepressOptions,
        pdf_options: &mut crate::pdf::PdfOptions,
    ) {
        if prepress.marks_style.is_none()
            && let Some(raw) = self.marks_style.as_deref()
        {
            prepress.marks_style = match raw.trim().to_ascii_lowercase().as_str() {
                "western" => Some(crate::style::MarkStyle::Western),
                "japanese" => Some(crate::style::MarkStyle::Japanese),
                _ => None,
            };
        }
        if prepress.imposition.is_none()
            && let Some(raw) = self.imposition.as_deref()
        {
            let mode = match raw.trim().to_ascii_lowercase().as_str() {
                "spread" => Some(crate::layout::ImpositionMode::Spread),
                "booklet" => Some(crate::layout::ImpositionMode::Booklet),
                _ => None,
            };
            if let Some(mode) = mode {
                let binding = match self
                    .binding
                    .as_deref()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("right") => crate::layout::BindingSide::Right,
                    _ => crate::layout::BindingSide::Left,
                };
                let mut imp = crate::layout::ImpositionOptions::new(mode)
                    .with_binding(binding)
                    .with_collation_marks(self.collation_marks);
                if let Some(sig) = self.signature_pages
                    && sig >= 4
                {
                    imp = imp.with_signature_pages(usize::from(sig));
                }
                prepress.imposition = Some(imp);
            }
        }
        prepress.color_bars |= self.color_bars;
        prepress.page_info |= self.page_info;
        prepress.convert_rgb_to_cmyk |= self.convert_rgb_to_cmyk;
        if let Some(v) = self.overprint_black_text
            && prepress.overprint_black_text
        {
            prepress.overprint_black_text = v;
        }
        if pdf_options.standard == crate::pdf::PdfStandard::Default
            && let Some(raw) = self.pdf_standard.as_deref()
        {
            pdf_options.standard = match raw.trim().to_ascii_lowercase().as_str() {
                "pdfa-2b" | "pdf/a-2b" => crate::pdf::PdfStandard::PdfA2b,
                "pdfa-3b" | "pdf/a-3b" => crate::pdf::PdfStandard::PdfA3b,
                "pdfa-4" | "pdf/a-4" => crate::pdf::PdfStandard::PdfA4,
                "pdfx-4" | "pdf/x-4" => crate::pdf::PdfStandard::PdfX4,
                "pdfx-6" | "pdf/x-6" => crate::pdf::PdfStandard::PdfX6,
                "pdfua-1" | "pdf/ua-1" => crate::pdf::PdfStandard::PdfUa1,
                _ => crate::pdf::PdfStandard::Default,
            };
        }
        if pdf_options.output_intent_name.is_none() && self.output_intent_name.is_some() {
            pdf_options.output_intent_name = self.output_intent_name.clone();
        }
    }
}

/// Parsed W3C / Vivliostyle Web Publication Manifest (`publication.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPubManifest {
    /// Publication title (`name`).
    #[serde(default)]
    pub name: Option<String>,
    /// BCP 47 language tag (`inLanguage`).
    #[serde(default, rename = "inLanguage")]
    pub in_language: Option<String>,
    /// Reading progression (`"ltr"` or `"rtl"`, `readingProgression`).
    #[serde(default, rename = "readingProgression")]
    pub reading_progression: Option<String>,
    /// Ordered chapter spine (`readingOrder`).
    #[serde(default, rename = "readingOrder")]
    pub reading_order: Vec<WebPubLink>,
    /// Shared auxiliary resources such as CSS stylesheets (`resources`).
    #[serde(default)]
    pub resources: Vec<WebPubLink>,
    /// Optional `sorane-mark` prepress metadata (`sorane:prepress`).
    #[serde(
        default,
        rename = "sorane:prepress",
        skip_serializing_if = "Option::is_none"
    )]
    pub prepress: Option<WebPubPrepress>,
}

/// Parse a `publication.json` Web Publication Manifest string into a [`WebPubManifest`].
///
/// # Examples
///
/// ```
/// use sorane_typeset::webpub::parse_webpub_manifest;
///
/// let manifest = parse_webpub_manifest(r#"{
///     "name": "Sample Book",
///     "inLanguage": "ja",
///     "readingProgression": "rtl",
///     "readingOrder": [{ "url": "ch01.html" }]
/// }"#)?;
/// assert_eq!(manifest.name.as_deref(), Some("Sample Book"));
/// assert_eq!(manifest.reading_order.len(), 1);
/// # Ok::<(), sorane_typeset::TypesetError>(())
/// ```
pub fn parse_webpub_manifest(json_str: &str) -> Result<WebPubManifest, TypesetError> {
    serde_json::from_str(json_str)
        .map_err(|e| TypesetError::WebPub(format!("failed to parse publication.json: {e}")))
}

mod assets;
mod render;
mod rewrite;

pub use assets::{
    MAX_TOTAL_LOCAL_IMAGE_BYTES, inline_local_images_in_css, inline_local_images_in_html,
    resolve_contained_file_under, resolve_css_imports_from_file, resolve_css_imports_in_text,
};
pub(crate) use assets::{
    MAX_WEBPUB_CHAPTERS, MAX_WEBPUB_RESOURCES, MAX_WEBPUB_TEXT_BYTES, MAX_WEBPUB_TOTAL_TEXT_BYTES,
    read_bounded_string,
};
pub use render::{
    render_webpub_chapters_to_pdf, render_webpub_chapters_to_pdf_with_metadata,
    render_webpub_chapters_to_pdf_with_prepress, render_webpub_directory_to_pdf,
    render_webpub_directory_to_pdf_with_metadata, render_webpub_directory_to_pdf_with_prepress,
    render_webpub_directory_with_transform, render_webpub_directory_with_transform_and_metadata,
    render_webpub_directory_with_transform_and_prepress,
    render_webpub_manifest_file_with_transform,
    render_webpub_manifest_file_with_transform_and_metadata,
    render_webpub_manifest_file_with_transform_and_prepress,
};
pub use rewrite::combine_webpub_chapters;
