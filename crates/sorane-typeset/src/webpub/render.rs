// SPDX-License-Identifier: MIT OR Apache-2.0

//! Multi-chapter WebPub loading and PDF rendering orchestration.

use std::path::Path;

use crate::{
    TypesetError,
    font::FontBundle,
    layout::{FragmentTree, paginate_document},
    pdf::{PdfMetadata, PdfOptions, PrepressOptions, render_pdf_with_prepress},
    prepare_document,
};

use super::{
    WebPubManifest,
    assets::{
        MAX_WEBPUB_CHAPTERS, MAX_WEBPUB_RESOURCES, MAX_WEBPUB_TEXT_BYTES,
        MAX_WEBPUB_TOTAL_TEXT_BYTES, inline_local_images_in_html, read_bounded_string,
        resolve_contained_file, resolve_css_imports_from_file, resolve_css_imports_in_text,
    },
    parse_webpub_manifest,
    rewrite::combine_webpub_chapters,
};

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF.
pub fn render_webpub_chapters_to_pdf(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_chapters_to_pdf_with_metadata(
        manifest,
        chapters,
        resource_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
    )
}

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF with
/// explicit [`PdfMetadata`] (including PDF/A-3 embedded attachments, falling back to chapter
/// `<meta>` tags for unset metadata fields).
pub fn render_webpub_chapters_to_pdf_with_metadata(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_chapters_to_pdf_with_prepress(
        manifest,
        chapters,
        resource_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
    )
}

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF with
/// explicit [`PdfMetadata`] and commercial offset [`PrepressOptions`] (Japanese double tonbo,
/// color bars, page info slug, overprint/OCG layers, sheetfed imposition, and strict preflight).
pub fn render_webpub_chapters_to_pdf_with_prepress(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    if chapters.is_empty() {
        return Err(TypesetError::WebPub(
            "publication readingOrder contains no chapters".to_owned(),
        ));
    }
    let (combined_html, merged_css) = combine_webpub_chapters(manifest, chapters, resource_css);
    let css_refs: Vec<&str> = merged_css.iter().map(String::as_str).collect();
    let doc = prepare_document(&combined_html, &css_refs);
    let effective_fonts = fonts.effective_for_stylesheet(&doc.stylesheet);
    let tree = paginate_document(&doc, &effective_fonts)?;

    let mut effective_opts = pdf_options.clone();
    let mut effective_prepress = prepress.clone();
    if let Some(ref manifest_prepress) = manifest.prepress {
        manifest_prepress.apply_defaults(&mut effective_prepress, &mut effective_opts);
    }
    if effective_opts.title.is_none() {
        effective_opts.title = manifest.name.clone();
    }
    if effective_opts.lang.is_none() {
        effective_opts.lang = manifest.in_language.clone().or_else(|| doc.lang.clone());
    }
    let effective_meta = metadata
        .clone()
        .with_fallback(&PdfMetadata::from_dom(&doc.dom));
    let pdf_bytes = render_pdf_with_prepress(
        &tree,
        &effective_fonts,
        &effective_opts,
        &effective_meta,
        &effective_prepress,
    )?;
    Ok((tree, pdf_bytes))
}

/// Load a WebPub manifest file, `base_css`, shared CSS resources, and ordered chapters,
/// applying `transform_chapter(url, path, raw_text)` to each chapter before inlining local
/// images and rendering a unified PDF.
pub fn render_webpub_manifest_file_with_transform<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_manifest_file_with_transform_and_metadata(
        manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_manifest_file_with_transform`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_manifest_file_with_transform_and_metadata<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_manifest_file_with_transform_and_prepress(
        manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_manifest_file_with_transform_and_metadata`], but also applies commercial
/// offset [`PrepressOptions`] (Japanese double tonbo, color bars, page info, overprint/OCG,
/// sheetfed imposition, and strict preflight).
#[allow(clippy::too_many_arguments)]
pub fn render_webpub_manifest_file_with_transform_and_prepress<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let dir = manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        ))
    })?;
    let canon_manifest = std::fs::canonicalize(manifest_path).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve manifest {}: {e}",
            manifest_path.display()
        ))
    })?;
    if !canon_manifest.starts_with(&canon_dir) || !canon_manifest.is_file() {
        return Err(TypesetError::WebPub(format!(
            "manifest escapes publication directory: {}",
            manifest_path.display()
        )));
    }
    load_and_render_webpub_with_transform(
        dir,
        &canon_dir,
        &canon_manifest,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        transform_chapter,
    )
}

/// Load `publication.json`, `base_css`, shared CSS resources, and ordered chapters from `dir`,
/// applying `transform_chapter(url, path, raw_text)` to each chapter before inlining local
/// images and rendering a unified PDF.
pub fn render_webpub_directory_with_transform<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_directory_with_transform_and_metadata(
        dir,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_directory_with_transform`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_directory_with_transform_and_metadata<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_directory_with_transform_and_prepress(
        dir,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_directory_with_transform_and_metadata`], but also applies commercial
/// offset [`PrepressOptions`].
#[allow(clippy::too_many_arguments)]
pub fn render_webpub_directory_with_transform_and_prepress<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        ))
    })?;
    let manifest_path = resolve_contained_file(&canon_dir, dir, "publication.json", "manifest")?;
    load_and_render_webpub_with_transform(
        dir,
        &canon_dir,
        &manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        transform_chapter,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_and_render_webpub_with_transform<F>(
    dir: &Path,
    canon_dir: &Path,
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    mut transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let manifest_text = read_bounded_string(manifest_path, MAX_WEBPUB_TEXT_BYTES).map_err(|e| {
        TypesetError::WebPub(format!("failed to read {}: {e}", manifest_path.display()))
    })?;
    let manifest = parse_webpub_manifest(&manifest_text)?;
    if manifest.reading_order.len() > MAX_WEBPUB_CHAPTERS {
        return Err(TypesetError::WebPub(format!(
            "publication readingOrder exceeds {MAX_WEBPUB_CHAPTERS} chapters"
        )));
    }
    if manifest.resources.len() > MAX_WEBPUB_RESOURCES {
        return Err(TypesetError::WebPub(format!(
            "publication resources exceed {MAX_WEBPUB_RESOURCES} entries"
        )));
    }

    let mut owned_css: Vec<String> = Vec::new();
    for css in base_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, canon_dir));
    }
    for res in &manifest.resources {
        if !res.url.to_ascii_lowercase().ends_with(".css") {
            continue;
        }
        let css_path = resolve_contained_file(canon_dir, dir, &res.url, "CSS resource")?;
        let css_text = resolve_css_imports_from_file(&css_path, canon_dir)?;
        owned_css.push(css_text);
    }
    for css in extra_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, canon_dir));
    }

    let mut chapters: Vec<(String, String)> = Vec::with_capacity(manifest.reading_order.len());
    let mut total_chapter_bytes = 0usize;
    for item in &manifest.reading_order {
        let chapter_path = resolve_contained_file(canon_dir, dir, &item.url, "chapter")?;
        let raw_text = read_bounded_string(&chapter_path, MAX_WEBPUB_TEXT_BYTES).map_err(|e| {
            TypesetError::WebPub(format!(
                "failed to read chapter {}: {e}",
                chapter_path.display()
            ))
        })?;
        total_chapter_bytes = total_chapter_bytes.saturating_add(raw_text.len());
        if total_chapter_bytes > MAX_WEBPUB_TOTAL_TEXT_BYTES {
            return Err(TypesetError::WebPub(format!(
                "publication chapters exceed {MAX_WEBPUB_TOTAL_TEXT_BYTES} byte cumulative limit"
            )));
        }
        let raw_html = transform_chapter(&item.url, &chapter_path, &raw_text)?;
        let chapter_dir = chapter_path.parent().unwrap_or(dir);
        let html = inline_local_images_in_html(&raw_html, chapter_dir, canon_dir);
        chapters.push((item.url.clone(), html));
    }

    let css_refs: Vec<&str> = owned_css.iter().map(String::as_str).collect();
    render_webpub_chapters_to_pdf_with_prepress(
        &manifest,
        &chapters,
        &css_refs,
        fonts,
        pdf_options,
        metadata,
        prepress,
    )
}

/// Load `publication.json`, shared CSS resources, and ordered HTML chapters from `dir`,
/// then paginate and render them into a single unified PDF.
pub fn render_webpub_directory_to_pdf(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_to_pdf_with_metadata(
        dir,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
    )
}

/// Like [`render_webpub_directory_to_pdf`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_directory_to_pdf_with_metadata(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_to_pdf_with_prepress(
        dir,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
    )
}

/// Like [`render_webpub_directory_to_pdf_with_metadata`], but also applies commercial offset
/// [`PrepressOptions`].
pub fn render_webpub_directory_to_pdf_with_prepress(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_with_transform_and_prepress(
        dir,
        &[],
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        |_url, _path, raw| Ok(raw.to_owned()),
    )
}
