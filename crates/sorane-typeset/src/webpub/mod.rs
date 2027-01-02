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
