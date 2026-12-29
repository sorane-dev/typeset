// SPDX-License-Identifier: MIT OR Apache-2.0

//! EPUB 3.3 package metadata and navigation generators:
//! - `META-INF/container.xml`
//! - `OEBPS/package.opf` (OPF 3.3 metadata, manifest, spine with `page-progression-direction`)
//! - `OEBPS/nav.xhtml` (EPUB 3 Navigation Document with TOC + Landmarks)
//! - `OEBPS/toc.ncx` (EPUB 2 compatibility navigation)
//! - `OEBPS/text/cover.xhtml` (responsive SVG cover page when a cover image is provided)

use super::{
    EpubAsset, EpubWritingMode,
    xhtml::{TocHeading, push_xml_escaped},
};

/// Prepared chapter metadata used to assemble OPF, NAV, and NCX documents.
#[derive(Debug, Clone)]
pub(crate) struct PackagedChapter {
    pub(crate) id: String,
    /// Path relative to `OEBPS/` (e.g. `text/ch001.xhtml`).
    pub(crate) opf_href: String,
    pub(crate) title: String,
    pub(crate) headings: Vec<TocHeading>,
    pub(crate) has_svg: bool,
    pub(crate) has_mathml: bool,
    pub(crate) is_toc_chapter: bool,
}

/// Resolved publication metadata for OPF / NAV / NCX generation.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedPackageMeta {
    pub(crate) identifier: String,
    pub(crate) title: String,
    pub(crate) lang: String,
    pub(crate) modified: String,
    pub(crate) authors: Vec<String>,
    pub(crate) publisher: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) subjects: Vec<String>,
    pub(crate) rights: Option<String>,
    pub(crate) writing_mode: EpubWritingMode,
    pub(crate) toc_title: String,
    pub(crate) include_ncx: bool,
}

/// Build `META-INF/container.xml` pointing to `OEBPS/package.opf`.
pub(crate) fn build_container_xml() -> &'static str {
    concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n",
        "  <rootfiles>\n",
        "    <rootfile full-path=\"OEBPS/package.opf\" media-type=\"application/oebps-package+xml\"/>\n",
        "  </rootfiles>\n",
        "</container>\n",
    )
}

/// Build a responsive SVG-wrapped XHTML5 cover page (`OEBPS/text/cover.xhtml`).
pub(crate) fn build_cover_xhtml(
    title: &str,
    lang: &str,
    cover_rel_from_text: &str,
    stylesheet_hrefs: &[&str],
) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE html>\n");
    out.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"");
    push_xml_escaped(lang, &mut out);
    out.push_str("\" lang=\"");
    push_xml_escaped(lang, &mut out);
    out.push_str("\">\n<head>\n  <meta charset=\"utf-8\"/>\n  <title>");
    push_xml_escaped(title, &mut out);
    out.push_str("</title>\n");
    for href in stylesheet_hrefs {
        out.push_str("  <link rel=\"stylesheet\" type=\"text/css\" href=\"");
        push_xml_escaped(href, &mut out);
        out.push_str("\"/>\n");
    }
    out.push_str("</head>\n<body class=\"sorane-cover\" epub:type=\"cover\">\n");
    out.push_str("  <div class=\"sorane-cover\">\n");
    out.push_str("    <img src=\"");
    push_xml_escaped(cover_rel_from_text, &mut out);
    out.push_str("\" alt=\"");
    push_xml_escaped(title, &mut out);
    out.push_str("\"/>\n");
    out.push_str("  </div>\n</body>\n</html>\n");
    out
}

/// Build `OEBPS/package.opf` conforming to EPUB 3.3.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_package_opf(
    meta: &ResolvedPackageMeta,
    chapters: &[PackagedChapter],
    stylesheets: &[(&str, &str)], // (id, opf_href)
    assets: &[EpubAsset],
    cover: Option<&EpubAsset>,
) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"pub-id\" xml:lang=\"");
    push_xml_escaped(&meta.lang, &mut out);
    out.push('"');
    if meta.writing_mode == EpubWritingMode::HorizontalRtl {
        out.push_str(" dir=\"rtl\"");
    }
    out.push_str(">\n");

    // Metadata
    out.push_str("  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n");
    out.push_str("    <dc:identifier id=\"pub-id\">");
    push_xml_escaped(&meta.identifier, &mut out);
    out.push_str("</dc:identifier>\n");

    out.push_str("    <dc:title>");
    push_xml_escaped(&meta.title, &mut out);
    out.push_str("</dc:title>\n");

    out.push_str("    <dc:language>");
    push_xml_escaped(&meta.lang, &mut out);
    out.push_str("</dc:language>\n");

    for author in &meta.authors {
        out.push_str("    <dc:creator>");
        push_xml_escaped(author, &mut out);
        out.push_str("</dc:creator>\n");
    }
    if let Some(ref publisher) = meta.publisher {
        out.push_str("    <dc:publisher>");
        push_xml_escaped(publisher, &mut out);
        out.push_str("</dc:publisher>\n");
    }
    if let Some(ref description) = meta.description {
        out.push_str("    <dc:description>");
        push_xml_escaped(description, &mut out);
        out.push_str("</dc:description>\n");
    }
    for subject in &meta.subjects {
        out.push_str("    <dc:subject>");
        push_xml_escaped(subject, &mut out);
        out.push_str("</dc:subject>\n");
    }
    if let Some(ref rights) = meta.rights {
        out.push_str("    <dc:rights>");
        push_xml_escaped(rights, &mut out);
        out.push_str("</dc:rights>\n");
    }

    out.push_str("    <meta property=\"dcterms:modified\">");
    push_xml_escaped(&meta.modified, &mut out);
    out.push_str("</meta>\n");

    // Accessibility metadata (EPUB Accessibility 1.1).
    let has_images = cover.is_some()
        || assets.iter().any(|a| a.media_type.starts_with("image/"))
        || chapters.iter().any(|c| c.has_svg);
    out.push_str("    <meta property=\"schema:accessMode\">textual</meta>\n");
    if has_images {
        out.push_str("    <meta property=\"schema:accessMode\">visual</meta>\n");
    }
    out.push_str("    <meta property=\"schema:accessModeSufficient\">textual</meta>\n");

    // Primary writing-mode hint recognized by Kindle KDP & Japanese readers.
    if let Some(pwm) = meta.writing_mode.primary_writing_mode_meta() {
        out.push_str("    <meta name=\"primary-writing-mode\" content=\"");
        out.push_str(pwm);
        out.push_str("\"/>\n");
    }
    if cover.is_some() {
        out.push_str("    <meta name=\"cover\" content=\"cover-image\"/>\n");
    }
    out.push_str("  </metadata>\n");

    // Manifest
    out.push_str("  <manifest>\n");
    out.push_str(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
    );
    if meta.include_ncx {
        out.push_str(
            "    <item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n",
        );
    }
    for (id, href) in stylesheets {
        out.push_str("    <item id=\"");
        push_xml_escaped(id, &mut out);
        out.push_str("\" href=\"");
        push_xml_escaped(href, &mut out);
        out.push_str("\" media-type=\"text/css\"/>\n");
    }
    if let Some(cov) = cover {
        out.push_str("    <item id=\"cover-image\" href=\"");
        push_xml_escaped(&cov.href, &mut out);
        out.push_str("\" media-type=\"");
        push_xml_escaped(&cov.media_type, &mut out);
        out.push_str("\" properties=\"cover-image\"/>\n");
        out.push_str(
            "    <item id=\"cover-page\" href=\"text/cover.xhtml\" media-type=\"application/xhtml+xml\"/>\n",
        );
    }
    for ch in chapters {
        let mut props: Vec<&str> = Vec::new();
        if ch.has_svg {
            props.push("svg");
        }
        if ch.has_mathml {
            props.push("mathml");
        }
        out.push_str("    <item id=\"");
        push_xml_escaped(&ch.id, &mut out);
        out.push_str("\" href=\"");
        push_xml_escaped(&ch.opf_href, &mut out);
        out.push_str("\" media-type=\"application/xhtml+xml\"");
        if !props.is_empty() {
            out.push_str(" properties=\"");
            out.push_str(&props.join(" "));
            out.push('"');
        }
        out.push_str("/>\n");
    }
    for (idx, asset) in assets.iter().enumerate() {
        out.push_str(&format!("    <item id=\"asset-{:04}\" href=\"", idx + 1));
        push_xml_escaped(&asset.href, &mut out);
        out.push_str("\" media-type=\"");
        push_xml_escaped(&asset.media_type, &mut out);
        out.push('"');
        if !asset.properties.is_empty() {
            out.push_str(" properties=\"");
            push_xml_escaped(&asset.properties.join(" "), &mut out);
            out.push('"');
        }
        out.push_str("/>\n");
    }
    out.push_str("  </manifest>\n");

    // Spine
    out.push_str("  <spine");
    if meta.include_ncx {
        out.push_str(" toc=\"ncx\"");
    }
    out.push_str(" page-progression-direction=\"");
    out.push_str(meta.writing_mode.page_progression_direction());
    out.push_str("\">\n");
    if cover.is_some() {
        out.push_str("    <itemref idref=\"cover-page\"/>\n");
    }
    for ch in chapters {
        out.push_str("    <itemref idref=\"");
        push_xml_escaped(&ch.id, &mut out);
        out.push_str("\"/>\n");
    }
    out.push_str("  </spine>\n");
    out.push_str("</package>\n");
    out
}

/// Build `OEBPS/nav.xhtml` containing both the EPUB 3 Table of Contents and Landmarks.
pub(crate) fn build_nav_xhtml(
    meta: &ResolvedPackageMeta,
    chapters: &[PackagedChapter],
    stylesheet_hrefs: &[&str],
    has_cover: bool,
) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE html>\n");
    out.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"");
    push_xml_escaped(&meta.lang, &mut out);
    out.push_str("\" lang=\"");
    push_xml_escaped(&meta.lang, &mut out);
    out.push_str("\" class=\"");
    out.push_str(meta.writing_mode.html_class());
    out.push('"');
    if meta.writing_mode == EpubWritingMode::HorizontalRtl {
        out.push_str(" dir=\"rtl\"");
    }
    out.push_str(">\n<head>\n  <meta charset=\"utf-8\"/>\n  <title>");
    push_xml_escaped(&meta.toc_title, &mut out);
    out.push_str("</title>\n");
    for href in stylesheet_hrefs {
        out.push_str("  <link rel=\"stylesheet\" type=\"text/css\" href=\"");
        push_xml_escaped(href, &mut out);
        out.push_str("\"/>\n");
    }
    out.push_str("</head>\n<body>\n");
    out.push_str("  <nav epub:type=\"toc\" id=\"toc\" role=\"doc-toc\">\n");
    out.push_str("    <h1>");
    push_xml_escaped(&meta.toc_title, &mut out);
    out.push_str("</h1>\n");
    out.push_str("    <ol>\n");

    let mut emitted_any = false;
    for ch in chapters {
        if ch.is_toc_chapter {
            continue;
        }
        emitted_any = true;
        write_chapter_toc_li(ch, &mut out);
    }
    if !emitted_any && let Some(first) = chapters.first() {
        write_chapter_toc_li(first, &mut out);
    }

    out.push_str("    </ol>\n");
    out.push_str("  </nav>\n");

    // Landmarks navigation (hidden in spine flow, used by Kindle / Apple Books "Go to Beginning").
    // Per EPUB 3.3 / EPUBCheck RSC-011, every landmark target must reference a spine item.
    let toc_spine_chapter = chapters.iter().find(|c| c.is_toc_chapter);
    let first_body = chapters
        .iter()
        .find(|c| !c.is_toc_chapter)
        .or_else(|| chapters.first());
    if has_cover || toc_spine_chapter.is_some() || first_body.is_some() {
        out.push_str("  <nav epub:type=\"landmarks\" id=\"landmarks\" hidden=\"\">\n");
        out.push_str("    <h2>Landmarks</h2>\n");
        out.push_str("    <ol>\n");
        if has_cover {
            out.push_str(
                "      <li><a epub:type=\"cover\" href=\"text/cover.xhtml\">Cover</a></li>\n",
            );
        }
        if let Some(toc_ch) = toc_spine_chapter {
            out.push_str("      <li><a epub:type=\"toc\" href=\"");
            push_xml_escaped(&toc_ch.opf_href, &mut out);
            out.push_str("\">");
            push_xml_escaped(&meta.toc_title, &mut out);
            out.push_str("</a></li>\n");
        }
        if let Some(body) = first_body {
            out.push_str("      <li><a epub:type=\"bodymatter\" href=\"");
            push_xml_escaped(&body.opf_href, &mut out);
            out.push_str("\">");
            push_xml_escaped(&body.title, &mut out);
            out.push_str("</a></li>\n");
        }
        out.push_str("    </ol>\n");
        out.push_str("  </nav>\n");
    }

    out.push_str("</body>\n</html>\n");
    out
}

fn write_chapter_toc_li(ch: &PackagedChapter, out: &mut String) {
    // Use the first h1 (if any) as the chapter anchor, and nest h2 headings underneath.
    let first_h1 = ch.headings.iter().find(|h| h.level == 1);
    let chapter_href = match first_h1 {
        Some(h) => format!("{}#{}", ch.opf_href, h.id),
        None => ch.opf_href.clone(),
    };
    let chapter_label = first_h1
        .map(|h| h.text.as_str())
        .unwrap_or(ch.title.as_str());

    let sub_headings: Vec<&TocHeading> = ch
        .headings
        .iter()
        .filter(|h| {
            if let Some(h1) = first_h1 {
                h.id != h1.id && h.level <= 2
            } else {
                h.level <= 2
            }
        })
        .collect();

    out.push_str("      <li><a href=\"");
    push_xml_escaped(&chapter_href, out);
    out.push_str("\">");
    push_xml_escaped(chapter_label, out);
    out.push_str("</a>");

    if !sub_headings.is_empty() {
        out.push_str("\n        <ol>\n");
        for sub in sub_headings {
            let sub_href = format!("{}#{}", ch.opf_href, sub.id);
            out.push_str("          <li><a href=\"");
            push_xml_escaped(&sub_href, out);
            out.push_str("\">");
            push_xml_escaped(&sub.text, out);
            out.push_str("</a></li>\n");
        }
        out.push_str("        </ol>\n      ");
    }
    out.push_str("</li>\n");
}

/// Build `OEBPS/toc.ncx` for EPUB 2 reader compatibility.
pub(crate) fn build_toc_ncx(meta: &ResolvedPackageMeta, chapters: &[PackagedChapter]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n");
    out.push_str("  <head>\n");
    out.push_str("    <meta name=\"dtb:uid\" content=\"");
    push_xml_escaped(&meta.identifier, &mut out);
    out.push_str("\"/>\n");
    out.push_str("    <meta name=\"dtb:depth\" content=\"2\"/>\n");
    out.push_str("    <meta name=\"dtb:totalPageCount\" content=\"0\"/>\n");
    out.push_str("    <meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n");
    out.push_str("  </head>\n");
    out.push_str("  <docTitle><text>");
    push_xml_escaped(&meta.title, &mut out);
    out.push_str("</text></docTitle>\n");
    out.push_str("  <navMap>\n");

    let mut play_order = 1usize;
    let visible: Vec<&PackagedChapter> = chapters.iter().filter(|c| !c.is_toc_chapter).collect();
    let targets: Vec<&PackagedChapter> = if visible.is_empty() {
        chapters.iter().take(1).collect()
    } else {
        visible
    };

    for ch in targets {
        let first_h1 = ch.headings.iter().find(|h| h.level == 1);
        let ch_href = match first_h1 {
            Some(h) => format!("{}#{}", ch.opf_href, h.id),
            None => ch.opf_href.clone(),
        };
        let ch_label = first_h1
            .map(|h| h.text.as_str())
            .unwrap_or(ch.title.as_str());

        let current_order = play_order;
        play_order += 1;
        out.push_str(&format!(
            "    <navPoint id=\"navpoint-{current_order}\" playOrder=\"{current_order}\">\n"
        ));
        out.push_str("      <navLabel><text>");
        push_xml_escaped(ch_label, &mut out);
        out.push_str("</text></navLabel>\n");
        out.push_str("      <content src=\"");
        push_xml_escaped(&ch_href, &mut out);
        out.push_str("\"/>\n");

        for sub in ch.headings.iter().filter(|h| {
            if let Some(h1) = first_h1 {
                h.id != h1.id && h.level <= 2
            } else {
                h.level <= 2
            }
        }) {
            let sub_order = play_order;
            play_order += 1;
            let sub_href = format!("{}#{}", ch.opf_href, sub.id);
            out.push_str(&format!(
                "      <navPoint id=\"navpoint-{sub_order}\" playOrder=\"{sub_order}\">\n"
            ));
            out.push_str("        <navLabel><text>");
            push_xml_escaped(&sub.text, &mut out);
            out.push_str("</text></navLabel>\n");
            out.push_str("        <content src=\"");
            push_xml_escaped(&sub_href, &mut out);
            out.push_str("\"/>\n");
            out.push_str("      </navPoint>\n");
        }

        out.push_str("    </navPoint>\n");
    }

    out.push_str("  </navMap>\n");
    out.push_str("</ncx>\n");
    out
}
