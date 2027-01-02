// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust, zero-`unsafe`, deterministic EPUB 3.3 publishing backend.
//!
//! Supports both reflowable general technical books (horizontal LTR with code blocks,
//! tables, SVG diagrams, MathML, figures, and popup footnotes) and Japanese vertical
//! writing publications (`vertical-rl` / `vertical-lr`, `page-progression-direction="rtl"`,
//! EBPAJ / Densho-kyo CSS conventions, ruby, tate-chu-yoko, and bouten).
//!
//! Works both in-memory (including `wasm32-unknown-unknown`) and against local WebPub
//! directories (`publication.json`).

mod css;
mod package;
mod xhtml;
mod zip;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::{
    TypesetError,
    dom::parse_html,
    pdf::{PdfMetadata, PdfOptions},
    webpub::{
        WebPubManifest, inline_local_images_in_html, parse_webpub_manifest,
        resolve_contained_file_under, resolve_css_imports_from_file, resolve_css_imports_in_text,
    },
};

use self::{
    css::{base_css_for_mode, detect_writing_mode_from_css, sanitize_css_for_epub},
    package::{
        PackagedChapter, ResolvedPackageMeta, build_container_xml, build_cover_xhtml,
        build_nav_xhtml, build_package_opf, build_toc_ncx,
    },
    xhtml::{ExtractedImagePool, fnv1a_64, serialize_chapter_xhtml},
    zip::{EpubZipWriter, should_compress_media_type},
};

/// Default deterministic `dcterms:modified` UTC timestamp used when none is specified.
pub const DEFAULT_EPUB_MODIFIED: &str = "2026-01-01T00:00:00Z";

/// Writing mode and spine page-progression direction for an EPUB 3.3 publication.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EpubWritingMode {
    /// Infer writing mode from CSS `writing-mode` declarations and `WebPubManifest::reading_progression`.
    #[default]
    Auto,
    /// Horizontal left-to-right prose (`page-progression-direction="ltr"`), default for technical books.
    HorizontalLtr,
    /// Horizontal right-to-left prose (`page-progression-direction="rtl"`).
    HorizontalRtl,
    /// Japanese / East Asian vertical right-to-left (`writing-mode: vertical-rl`, `page-progression-direction="rtl"`).
    VerticalRl,
    /// Vertical left-to-right (`writing-mode: vertical-lr`, `page-progression-direction="ltr"`).
    VerticalLr,
}

impl EpubWritingMode {
    pub(crate) fn page_progression_direction(self) -> &'static str {
        match self {
            Self::VerticalRl | Self::HorizontalRtl => "rtl",
            Self::Auto | Self::HorizontalLtr | Self::VerticalLr => "ltr",
        }
    }

    pub(crate) fn html_class(self) -> &'static str {
        match self {
            Self::VerticalRl => "vrtl",
            Self::VerticalLr => "vltr",
            Self::HorizontalRtl => "hrtl",
            Self::Auto | Self::HorizontalLtr => "hltr",
        }
    }

    pub(crate) fn primary_writing_mode_meta(self) -> Option<&'static str> {
        match self {
            Self::VerticalRl => Some("vertical-rl"),
            Self::VerticalLr => Some("vertical-lr"),
            Self::HorizontalLtr | Self::HorizontalRtl | Self::Auto => None,
        }
    }

    /// Parse a case-insensitive EPUB writing-mode identifier (`auto`, `horizontal`,
    /// `horizontal-rtl`, `vertical-rl`, or `vertical-lr`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "horizontal" | "horizontal-ltr" | "horizontal-tb" | "ltr" => Ok(Self::HorizontalLtr),
            "horizontal-rtl" | "rtl" => Ok(Self::HorizontalRtl),
            "vertical" | "vertical-rl" | "vrtl" => Ok(Self::VerticalRl),
            "vertical-lr" | "vltr" => Ok(Self::VerticalLr),
            other => Err(format!(
                "unknown EPUB writing mode {other:?}; expected auto, horizontal, vertical-rl, vertical-lr, or horizontal-rtl"
            )),
        }
    }
}

impl std::str::FromStr for EpubWritingMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Binary asset packaged inside `OEBPS/` (e.g. cover image, diagram image, or embedded font).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubAsset {
    /// Path relative to `OEBPS/` (e.g. `"images/cover.png"` or `"fonts/body.woff2"`).
    pub href: String,
    /// IANA media type (e.g. `"image/png"`, `"image/jpeg"`, `"image/svg+xml"`, `"font/woff2"`).
    pub media_type: String,
    /// Raw asset payload bytes.
    pub bytes: Vec<u8>,
    /// Optional OPF manifest `properties` tokens (e.g. `"cover-image"`).
    pub properties: Vec<String>,
}

impl EpubAsset {
    /// Construct a new EPUB binary asset.
    pub fn new(
        href: impl Into<String>,
        media_type: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            href: href.into(),
            media_type: media_type.into(),
            bytes: bytes.into(),
            properties: Vec::new(),
        }
    }
}

/// Single chapter input for multi-chapter EPUB assembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubChapter {
    /// Original chapter URL or filename used for cross-chapter `href` resolution (e.g. `"ch01.html"`).
    pub source_url: String,
    /// Optional explicit chapter display title (falls back to `<title>` or first `<h1>`).
    pub title: Option<String>,
    /// Chapter HTML5 source document.
    pub html: String,
    /// Marks a generated TOC chapter so `nav.xhtml` avoids listing itself redundantly.
    pub is_toc: bool,
}

impl EpubChapter {
    /// Create a regular content chapter from its source URL and HTML5 payload.
    pub fn new(source_url: impl Into<String>, html: impl Into<String>) -> Self {
        Self {
            source_url: source_url.into(),
            title: None,
            html: html.into(),
            is_toc: false,
        }
    }

    /// Attach an explicit chapter display title.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        let s = title.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.title = Some(trimmed.to_owned());
        }
        self
    }
}

/// Options controlling EPUB 3.3 generation.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubOptions {
    /// Publication title (`dc:title`). Falls back to manifest/DOM `<title>` when `None`.
    pub title: Option<String>,
    /// BCP 47 language tag (`dc:language`, e.g. `"ja"`, `"en"`). Falls back to manifest/DOM `lang`.
    pub lang: Option<String>,
    /// Unique publication identifier (`dc:identifier`). Auto-derived deterministically when `None`.
    pub identifier: Option<String>,
    /// UTC modification timestamp in `YYYY-MM-DDThh:mm:ssZ` format (`dcterms:modified`).
    /// Defaults to [`DEFAULT_EPUB_MODIFIED`] for byte-identical reproducible output.
    pub modified: Option<String>,
    /// Author / creator names (`dc:creator`).
    pub authors: Vec<String>,
    /// Optional publisher name (`dc:publisher`).
    pub publisher: Option<String>,
    /// Optional publication summary / description (`dc:description`).
    pub description: Option<String>,
    /// Subject tags / keywords (`dc:subject`).
    pub subjects: Vec<String>,
    /// Optional rights / copyright statement (`dc:rights`).
    pub rights: Option<String>,
    /// Writing mode and page progression direction. Defaults to [`EpubWritingMode::Auto`].
    pub writing_mode: EpubWritingMode,
    /// Include built-in EPUB base stylesheet (horizontal technical book or Japanese vertical-rl).
    /// Defaults to `true`.
    pub include_base_css: bool,
    /// Include EPUB 2 compatibility `OEBPS/toc.ncx` alongside EPUB 3 `OEBPS/nav.xhtml`.
    /// Defaults to `true`.
    pub include_ncx: bool,
    /// Optional heading for the generated TOC navigation document.
    pub toc_title: Option<String>,
    /// Optional cover image packaged with `properties="cover-image"` and a dedicated cover page.
    pub cover_image: Option<EpubAsset>,
    /// Additional binary assets packaged under `OEBPS/` (e.g. custom fonts or auxiliary images).
    pub extra_assets: Vec<EpubAsset>,
}

impl Default for EpubOptions {
    fn default() -> Self {
        Self {
            title: None,
            lang: None,
            identifier: None,
            modified: None,
            authors: Vec::new(),
            publisher: None,
            description: None,
            subjects: Vec::new(),
            rights: None,
            writing_mode: EpubWritingMode::Auto,
            include_base_css: true,
            include_ncx: true,
            toc_title: None,
            cover_image: None,
            extra_assets: Vec::new(),
        }
    }
}

impl EpubOptions {
    /// Populate EPUB metadata defaults from existing [`PdfOptions`] and [`PdfMetadata`].
    pub fn from_pdf_options_and_metadata(pdf: &PdfOptions, meta: &PdfMetadata) -> Self {
        Self {
            title: pdf.title.clone(),
            lang: pdf.lang.clone(),
            identifier: meta.document_id.clone(),
            authors: meta.authors.clone(),
            description: meta.subject.clone(),
            subjects: meta.keywords.clone(),
            ..Self::default()
        }
    }
}

/// Convert a single HTML5 document and optional CSS stylesheets directly into EPUB 3.3 bytes.
///
/// # Examples
///
/// ```
/// use sorane_typeset::epub::{EpubOptions, render_html_to_epub};
///
/// let html = r#"<!doctype html><html lang="en"><body><h1>Hello EPUB</h1><p>Body.</p></body></html>"#;
/// let opts = EpubOptions::default();
/// let epub_a = render_html_to_epub(html, &[], &opts)?;
/// let epub_b = render_html_to_epub(html, &[], &opts)?;
/// assert_eq!(&epub_a[..2], b"PK");
/// assert_eq!(epub_a, epub_b);
/// # Ok::<(), sorane_typeset::TypesetError>(())
/// ```
pub fn render_html_to_epub(
    html: &str,
    extra_css: &[&str],
    options: &EpubOptions,
) -> Result<Vec<u8>, TypesetError> {
    let chapter = EpubChapter::new("index.html", html);
    render_chapters_to_epub(&[chapter], extra_css, options)
}

/// Convert an ordered list of HTML5 chapters and optional CSS stylesheets into EPUB 3.3 bytes.
pub fn render_chapters_to_epub(
    chapters: &[EpubChapter],
    extra_css: &[&str],
    options: &EpubOptions,
) -> Result<Vec<u8>, TypesetError> {
    build_epub_inner(None, chapters, extra_css, options)
}

/// Convert an in-memory [`WebPubManifest`] and its ordered `(url, html)` chapters into EPUB 3.3 bytes.
pub fn render_webpub_chapters_to_epub(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    options: &EpubOptions,
) -> Result<Vec<u8>, TypesetError> {
    let epub_chapters: Vec<EpubChapter> = chapters
        .iter()
        .enumerate()
        .map(|(idx, (url, html))| {
            let link = manifest.reading_order.get(idx);
            let is_toc = link.is_some_and(|l| {
                l.rel
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case("contents") || r.eq_ignore_ascii_case("toc"))
            });
            let mut ch = EpubChapter::new(url.clone(), html.clone());
            ch.is_toc = is_toc;
            if let Some(name) = link.and_then(|l| l.name.as_deref()) {
                ch = ch.with_title(name);
            }
            ch
        })
        .collect();
    build_epub_inner(Some(manifest), &epub_chapters, resource_css, options)
}

/// Load a WebPub manifest file (`publication.json`), shared CSS resources, and ordered chapters,
/// applying `transform_chapter(url, path, raw_text)` to each chapter before packaging into EPUB 3.3.
pub fn render_webpub_manifest_file_to_epub_with_transform<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    options: &EpubOptions,
    mut transform_chapter: F,
) -> Result<Vec<u8>, TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let dir = manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
        TypesetError::EpubEncode(format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        ))
    })?;
    let manifest_rel = manifest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            TypesetError::EpubEncode(format!(
                "invalid manifest filename: {}",
                manifest_path.display()
            ))
        })?;
    let canon_manifest = resolve_contained_file_under(&canon_dir, dir, manifest_rel, "manifest")?;
    let manifest_text =
        crate::webpub::read_bounded_string(&canon_manifest, crate::webpub::MAX_WEBPUB_TEXT_BYTES)
            .map_err(|e| {
            TypesetError::EpubEncode(format!("failed to read {}: {e}", canon_manifest.display()))
        })?;
    let manifest = parse_webpub_manifest(&manifest_text)?;
    if manifest.reading_order.len() > crate::webpub::MAX_WEBPUB_CHAPTERS {
        return Err(TypesetError::EpubEncode(format!(
            "EPUB publication readingOrder exceeds {} chapters",
            crate::webpub::MAX_WEBPUB_CHAPTERS
        )));
    }
    if manifest.resources.len() > crate::webpub::MAX_WEBPUB_RESOURCES {
        return Err(TypesetError::EpubEncode(format!(
            "EPUB publication resources exceed {} entries",
            crate::webpub::MAX_WEBPUB_RESOURCES
        )));
    }

    let mut owned_css: Vec<String> = Vec::new();
    for css in base_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, &canon_dir));
    }
    for res in &manifest.resources {
        if !res.url.to_ascii_lowercase().ends_with(".css") {
            continue;
        }
        let css_path = resolve_contained_file_under(&canon_dir, dir, &res.url, "CSS resource")?;
        owned_css.push(resolve_css_imports_from_file(&css_path, &canon_dir)?);
    }
    for css in extra_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, &canon_dir));
    }

    let mut chapters: Vec<(String, String)> = Vec::with_capacity(manifest.reading_order.len());
    let mut total_chapter_bytes = 0usize;
    for item in &manifest.reading_order {
        let chapter_path = resolve_contained_file_under(&canon_dir, dir, &item.url, "chapter")?;
        let raw_text =
            crate::webpub::read_bounded_string(&chapter_path, crate::webpub::MAX_WEBPUB_TEXT_BYTES)
                .map_err(|e| {
                    TypesetError::EpubEncode(format!(
                        "failed to read chapter {}: {e}",
                        chapter_path.display()
                    ))
                })?;
        total_chapter_bytes = total_chapter_bytes.saturating_add(raw_text.len());
        if total_chapter_bytes > crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES {
            return Err(TypesetError::EpubEncode(format!(
                "EPUB chapters exceed {} byte cumulative text limit",
                crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES
            )));
        }
        let raw_html = transform_chapter(&item.url, &chapter_path, &raw_text)?;
        let chapter_dir = chapter_path.parent().unwrap_or(dir);
        let html = inline_local_images_in_html(&raw_html, chapter_dir, &canon_dir);
        chapters.push((item.url.clone(), html));
    }

    let css_refs: Vec<&str> = owned_css.iter().map(String::as_str).collect();
    render_webpub_chapters_to_epub(&manifest, &chapters, &css_refs, options)
}

/// Load `publication.json`, shared CSS resources, and ordered HTML chapters from `dir`
/// and package them directly into an EPUB 3.3 archive.
pub fn render_webpub_directory_to_epub(
    dir: &Path,
    extra_css: &[&str],
    options: &EpubOptions,
) -> Result<Vec<u8>, TypesetError> {
    let manifest_path = dir.join("publication.json");
    render_webpub_manifest_file_to_epub_with_transform(
        &manifest_path,
        &[],
        extra_css,
        options,
        |_url, _path, raw| Ok(raw.to_owned()),
    )
}

fn build_epub_inner(
    manifest: Option<&WebPubManifest>,
    chapters: &[EpubChapter],
    extra_css: &[&str],
    options: &EpubOptions,
) -> Result<Vec<u8>, TypesetError> {
    if chapters.is_empty() {
        return Err(TypesetError::EpubEncode(
            "EPUB publication contains no chapters".to_owned(),
        ));
    }
    if chapters.len() > crate::webpub::MAX_WEBPUB_CHAPTERS {
        return Err(TypesetError::EpubEncode(format!(
            "EPUB publication exceeds {} chapters",
            crate::webpub::MAX_WEBPUB_CHAPTERS
        )));
    }
    let total_html_bytes = chapters
        .iter()
        .try_fold(0usize, |acc, ch| acc.checked_add(ch.html.len()))
        .unwrap_or(usize::MAX);
    if total_html_bytes > crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES {
        return Err(TypesetError::EpubEncode(format!(
            "EPUB chapter HTML exceeds {} byte cumulative limit",
            crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES
        )));
    }

    // Parse every chapter once to gather metadata, embedded `<style>` blocks, and DOMs.
    let parsed_doms: Vec<_> = chapters.iter().map(|ch| parse_html(&ch.html)).collect();

    let mut raw_css_blocks: Vec<String> = Vec::new();
    let mut seen_css: BTreeSet<String> = BTreeSet::new();
    let mut push_css = |block: &str| {
        let trimmed = block.trim();
        if !trimmed.is_empty() && seen_css.insert(trimmed.to_owned()) {
            raw_css_blocks.push(trimmed.to_owned());
        }
    };
    for css in extra_css {
        push_css(css);
    }
    for dom in &parsed_doms {
        for style_text in dom.extract_style_texts() {
            push_css(&style_text);
        }
    }

    // Merge fallback metadata from DOM `<meta>` tags, WebPubManifest, and explicit EpubOptions.
    let mut dom_meta = PdfMetadata::default();
    let mut first_dom_title: Option<String> = None;
    let mut first_dom_lang: Option<String> = None;
    for dom in &parsed_doms {
        dom_meta = dom_meta.with_fallback(&PdfMetadata::from_dom(dom));
        if first_dom_title.is_none() {
            first_dom_title = dom.title();
        }
        if first_dom_lang.is_none() {
            first_dom_lang = dom.lang().map(str::to_owned);
        }
    }

    let title = options
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            manifest
                .and_then(|m| m.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            first_dom_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            chapters
                .first()
                .and_then(|c| c.title.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Untitled Publication")
        .to_owned();

    let lang = options
        .lang
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            manifest
                .and_then(|m| m.in_language.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            first_dom_lang
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("en")
        .to_owned();

    let combined_raw_css = raw_css_blocks.join("\n\n");
    let writing_mode = resolve_writing_mode(
        options.writing_mode,
        manifest.and_then(|m| m.reading_progression.as_deref()),
        &parsed_doms[0],
        &combined_raw_css,
        &lang,
    );

    let authors = if !options.authors.is_empty() {
        options.authors.clone()
    } else {
        dom_meta.authors.clone()
    };
    let description = options
        .description
        .clone()
        .or_else(|| dom_meta.subject.clone());
    let subjects = if !options.subjects.is_empty() {
        options.subjects.clone()
    } else {
        dom_meta.keywords.clone()
    };

    let modified = match options
        .modified
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ts) => {
            if !is_valid_epub_modified_timestamp(ts) {
                return Err(TypesetError::EpubEncode(format!(
                    "invalid EPUB dcterms:modified timestamp {ts:?}; expected YYYY-MM-DDThh:mm:ssZ"
                )));
            }
            ts.to_owned()
        }
        None => DEFAULT_EPUB_MODIFIED.to_owned(),
    };

    let identifier = options
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            dom_meta
                .document_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| deterministic_urn_uuid(&title, &lang, chapters));

    let toc_title = options
        .toc_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if lang.to_ascii_lowercase().starts_with("ja") {
                "目次".to_owned()
            } else {
                "Table of Contents".to_owned()
            }
        });

    let sanitized_user_css = sanitize_css_for_epub(&combined_raw_css);
    let mut stylesheet_entries: Vec<(&str, &str, String)> = Vec::new();
    if options.include_base_css {
        stylesheet_entries.push((
            "css-base",
            "styles/base.css",
            base_css_for_mode(writing_mode),
        ));
    }
    if !sanitized_user_css.is_empty() {
        stylesheet_entries.push((
            "css-book",
            "styles/book.css",
            format!("@charset \"UTF-8\";\n\n{sanitized_user_css}\n"),
        ));
    }

    let text_css_hrefs: Vec<String> = stylesheet_entries
        .iter()
        .map(|(_, href, _)| format!("../{href}"))
        .collect();
    let text_css_refs: Vec<&str> = text_css_hrefs.iter().map(String::as_str).collect();
    let nav_css_refs: Vec<&str> = stylesheet_entries
        .iter()
        .map(|(_, href, _)| *href)
        .collect();

    // Build source URL -> EPUB chapter filename mapping for cross-chapter link rewriting.
    let mut chapter_url_map: BTreeMap<String, String> = BTreeMap::new();
    let chapter_filenames: Vec<String> = (0..chapters.len())
        .map(|idx| format!("ch{:03}.xhtml", idx + 1))
        .collect();
    for (idx, ch) in chapters.iter().enumerate() {
        let target = &chapter_filenames[idx];
        let norm = ch
            .source_url
            .strip_prefix("./")
            .unwrap_or(&ch.source_url)
            .to_owned();
        chapter_url_map.insert(norm.clone(), target.clone());
        let lower = norm.to_ascii_lowercase();
        if let Some(stem_len) = lower
            .strip_suffix(".markdown")
            .or_else(|| lower.strip_suffix(".md"))
            .map(str::len)
        {
            chapter_url_map
                .entry(format!("{}.html", &norm[..stem_len]))
                .or_insert_with(|| target.clone());
        } else if let Some(stem_len) = lower
            .strip_suffix(".html")
            .or_else(|| lower.strip_suffix(".htm"))
            .map(str::len)
        {
            chapter_url_map
                .entry(format!("{}.md", &norm[..stem_len]))
                .or_insert_with(|| target.clone());
        }
    }

    // Serialize each chapter to EPUB 3.3 XHTML5 and extract deduplicated binary images.
    let mut image_pool = ExtractedImagePool::default();
    let mut packaged_chapters: Vec<PackagedChapter> = Vec::with_capacity(chapters.len());
    let mut chapter_xhtmls: Vec<(String, String)> = Vec::with_capacity(chapters.len());

    for (idx, (ch, dom)) in chapters.iter().zip(parsed_doms.iter()).enumerate() {
        let ch_id = format!("ch-{:03}", idx + 1);
        let ch_filename = &chapter_filenames[idx];
        let opf_href = format!("text/{ch_filename}");
        let ch_lang = dom.lang().unwrap_or(&lang);
        let ch_title = ch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| dom.title())
            .unwrap_or_else(|| format!("Chapter {}", idx + 1));

        let serialized = serialize_chapter_xhtml(
            dom,
            &ch_title,
            ch_lang,
            writing_mode,
            &text_css_refs,
            &ch.source_url,
            &chapter_url_map,
            &mut image_pool,
        );

        let final_title = if ch.title.is_some() || dom.title().is_some() {
            ch_title
        } else if let Some(h1) = serialized.headings.iter().find(|h| h.level == 1) {
            h1.text.clone()
        } else {
            ch_title
        };

        packaged_chapters.push(PackagedChapter {
            id: ch_id,
            opf_href: opf_href.clone(),
            title: final_title,
            headings: serialized.headings,
            has_svg: serialized.has_svg,
            has_mathml: serialized.has_mathml,
            is_toc_chapter: ch.is_toc,
        });
        chapter_xhtmls.push((format!("OEBPS/{opf_href}"), serialized.xhtml));
    }

    let mut all_assets = image_pool.into_assets();
    for asset in &options.extra_assets {
        let mut norm = asset.clone();
        norm.href = norm.href.trim_start_matches("./").to_owned();
        if norm.media_type.eq_ignore_ascii_case("image/svg+xml") {
            norm.bytes =
                crate::svg_compat::sanitize_svg_for_epub(&norm.bytes).ok_or_else(|| {
                    TypesetError::EpubEncode(format!(
                        "invalid or oversized SVG EPUB asset: {}",
                        norm.href
                    ))
                })?;
        }
        all_assets.push(norm);
    }

    let normalized_cover = match options.cover_image.as_ref() {
        Some(cov) => {
            let mut norm = cov.clone();
            norm.href = norm.href.trim_start_matches("./").to_owned();
            if norm.media_type.eq_ignore_ascii_case("image/svg+xml") {
                norm.bytes =
                    crate::svg_compat::sanitize_svg_for_epub(&norm.bytes).ok_or_else(|| {
                        TypesetError::EpubEncode("invalid or oversized SVG cover image".to_owned())
                    })?;
            }
            Some(norm)
        }
        None => None,
    };

    let pkg_meta = ResolvedPackageMeta {
        identifier,
        title: title.clone(),
        lang: lang.clone(),
        modified,
        authors,
        publisher: options.publisher.clone(),
        description,
        subjects,
        rights: options.rights.clone(),
        writing_mode,
        toc_title,
        include_ncx: options.include_ncx,
    };

    let stylesheet_manifest: Vec<(&str, &str)> = stylesheet_entries
        .iter()
        .map(|(id, href, _)| (*id, *href))
        .collect();

    let package_opf = build_package_opf(
        &pkg_meta,
        &packaged_chapters,
        &stylesheet_manifest,
        &all_assets,
        normalized_cover.as_ref(),
    );
    let nav_xhtml = build_nav_xhtml(
        &pkg_meta,
        &packaged_chapters,
        &nav_css_refs,
        normalized_cover.is_some(),
    );

    // Assemble deterministic OCF ZIP archive.
    let mut zip = EpubZipWriter::new()?;
    zip.add_entry(
        "META-INF/container.xml",
        build_container_xml().as_bytes(),
        true,
    )?;
    zip.add_entry("OEBPS/package.opf", package_opf.as_bytes(), true)?;
    zip.add_entry("OEBPS/nav.xhtml", nav_xhtml.as_bytes(), true)?;
    if options.include_ncx {
        let ncx = build_toc_ncx(&pkg_meta, &packaged_chapters);
        zip.add_entry("OEBPS/toc.ncx", ncx.as_bytes(), true)?;
    }
    for (_, href, content) in &stylesheet_entries {
        zip.add_entry(&format!("OEBPS/{href}"), content.as_bytes(), true)?;
    }
    if let Some(ref cover) = normalized_cover {
        let cover_rel_from_text = format!("../{}", cover.href);
        let cover_xhtml = build_cover_xhtml(&title, &lang, &cover_rel_from_text, &text_css_refs);
        zip.add_entry("OEBPS/text/cover.xhtml", cover_xhtml.as_bytes(), true)?;
        zip.add_entry(
            &format!("OEBPS/{}", cover.href),
            &cover.bytes,
            should_compress_media_type(&cover.media_type),
        )?;
    }
    for (path, xhtml) in &chapter_xhtmls {
        zip.add_entry(path, xhtml.as_bytes(), true)?;
    }
    for asset in &all_assets {
        zip.add_entry(
            &format!("OEBPS/{}", asset.href),
            &asset.bytes,
            should_compress_media_type(&asset.media_type),
        )?;
    }

    zip.finish()
}

fn resolve_writing_mode(
    explicit: EpubWritingMode,
    manifest_progression: Option<&str>,
    dom: &crate::dom::Dom,
    raw_css: &str,
    lang: &str,
) -> EpubWritingMode {
    if explicit != EpubWritingMode::Auto {
        return explicit;
    }
    if let Some(css_mode) = detect_writing_mode_from_css(dom, raw_css) {
        return css_mode;
    }
    if manifest_progression.is_some_and(|p| p.trim().eq_ignore_ascii_case("rtl")) {
        let l = lang.to_ascii_lowercase();
        if l.starts_with("ja") || l.starts_with("zh") || l.starts_with("ko") {
            return EpubWritingMode::VerticalRl;
        }
        return EpubWritingMode::HorizontalRtl;
    }
    EpubWritingMode::HorizontalLtr
}

fn deterministic_urn_uuid(title: &str, lang: &str, chapters: &[EpubChapter]) -> String {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(b"sorane-typeset:epub:v1:");
    buf.extend_from_slice(title.as_bytes());
    buf.push(0);
    buf.extend_from_slice(lang.as_bytes());
    buf.push(0);
    for ch in chapters {
        buf.extend_from_slice(ch.source_url.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&(ch.html.len() as u64).to_le_bytes());
        buf.extend_from_slice(&fnv1a_64(ch.html.as_bytes()).to_le_bytes());
    }
    let hi = fnv1a_64(&buf);
    buf.push(0xff);
    let lo = fnv1a_64(&buf);

    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..16].copy_from_slice(&lo.to_be_bytes());
    // Set UUID v5 version (0101) and RFC 4122 variant (10xx).
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn is_valid_epub_modified_timestamp(ts: &str) -> bool {
    let b = ts.as_bytes();
    if b.len() != 20 {
        return false;
    }
    let digits = |idxs: &[usize]| idxs.iter().all(|&i| b[i].is_ascii_digit());
    if !(digits(&[0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18])
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'Z')
    {
        return false;
    }
    let d2 = |i: usize| (b[i] - b'0') * 10 + (b[i + 1] - b'0');
    let month = d2(5);
    let day = d2(8);
    let hour = d2(11);
    let minute = d2(14);
    let second = d2(17);
    (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour <= 23
        && minute <= 59
        && second <= 59
}
