// SPDX-License-Identifier: MIT OR Apache-2.0

//! Standalone Pure Rust CSS Paged Media CLI (`sorane-typeset`).
//!
//! Converts Markdown (`.md` / `.markdown`), HTML5 (`.html` / `.htm`), or W3C / Vivliostyle
//! Web Publications (`publication.json` / directory) directly into deterministic PDF bytes
//! without a browser engine.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod cli;
mod revision;

use cli::{
    args::{
        CliConfig, InputMode, MAX_CLI_PROJECT_ENTRIES, MAX_CLI_TEXT_BYTES,
        MAX_CLI_TOTAL_CHAPTER_BYTES, OutputFormat, detect_mode, detect_output_format, parse_args,
        read_bounded_string_cli,
    },
    fonts::load_fonts,
    markdown::{enhance_markdown_figures, is_markdown_path, render_markdown_chapter_html},
};

use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use sorane_mark::typesetting::Settings;
use sorane_mark::{
    BASE_CSS, FootnoteMode, HeadingIds, ProjectConfig, PublicationTocChapter, RenderOptions,
    StandaloneOptions, TOC_ENTRY_PLACEHOLDER, Theme, WritingMode, build_paged_media_css,
    build_shared_publication_css, extract_toc_headings, find_auto_toc_insert_index,
    generate_publication_toc_html, should_include_chapter_in_toc,
};
use sorane_typeset::{
    catalog::{paginate_catalog, parse_catalog_json},
    diff::{build_revision_proof_tree, diff_fragment_trees},
    epub::{
        EpubAsset, EpubOptions, EpubWritingMode, render_html_to_epub,
        render_webpub_chapters_to_epub, render_webpub_manifest_file_to_epub_with_transform,
    },
    font::FontBundle,
    layout::{DrawItem, FragmentTree, PageFragment, SemanticTag, TableCellTag, paginate_document},
    pdf::{
        PdfMetadata, PreflightSeverity, preflight_fragment_tree, preflight_pdf,
        preflight_report_to_html, render_pdf_with_prepress,
    },
    prepare_document,
    webpub::{
        WebPubLink, WebPubManifest, WebPubPrepress, inline_local_images_in_html,
        parse_webpub_manifest, render_webpub_chapters_to_pdf_with_prepress,
        render_webpub_manifest_file_with_transform_and_prepress, resolve_contained_file_under,
        resolve_css_imports_from_file,
    },
};

fn has_explicit_print_cli_opts(cfg: &CliConfig) -> bool {
    cfg.page_size.is_some()
        || cfg.page_margin.is_some()
        || cfg.writing_mode.is_some()
        || cfg.spread
        || cfg.target_counter_pages
        || cfg.heading_numbers
        || cfg.heading_number_depth.is_some()
        || cfg.heading_number_style.is_some()
        || cfg.frontmatter_roman_pages
        || cfg.inline_footnotes
        || cfg.profile.is_some()
}

fn run_webpub_mode(
    input_path: &Path,
    cfg: &CliConfig,
    css_refs: &[&str],
    fonts: &FontBundle,
) -> Result<(FragmentTree, Vec<u8>), String> {
    let (dir, manifest_path) = if input_path.is_dir() {
        (input_path, input_path.join("publication.json"))
    } else {
        let d = input_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        (d, input_path.to_path_buf())
    };
    let canon_dir = fs::canonicalize(dir).map_err(|e| {
        format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        )
    })?;
    let manifest_rel = manifest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid manifest filename: {}", manifest_path.display()))?;
    let canon_manifest = resolve_contained_file_under(&canon_dir, dir, manifest_rel, "manifest")
        .map_err(|e| e.to_string())?;
    let manifest_text = read_bounded_string_cli(&canon_manifest, MAX_CLI_TEXT_BYTES, "manifest")?;
    let manifest = parse_webpub_manifest(&manifest_text).map_err(|e| e.to_string())?;

    let has_md = manifest
        .reading_order
        .iter()
        .any(|entry| is_markdown_path(&entry.url));
    let has_manifest_css = manifest
        .resources
        .iter()
        .any(|res| res.url.to_ascii_lowercase().ends_with(".css"));

    let mut base_css: Vec<String> = Vec::new();
    if has_md && !cfg.no_print_styles {
        base_css.push(format!("@layer sorane-base {{\n{BASE_CSS}\n}}\n"));
        if (!has_manifest_css && cfg.extra_css.is_empty()) || has_explicit_print_cli_opts(cfg) {
            let standalone_opts = StandaloneOptions {
                print_styles: true,
                page_size: cfg.page_size.clone(),
                page_margin: cfg.page_margin.clone(),
                writing_mode: cfg.writing_mode.unwrap_or_default(),
                typesetting: cfg.profile.map(Settings::new),
                spread: cfg.spread,
                target_counter_pages: cfg.target_counter_pages,
                paged_footnotes_css: cfg.inline_footnotes,
                ..StandaloneOptions::default()
            };
            let lang = manifest
                .in_language
                .as_deref()
                .or(cfg.pdf.lang.as_deref())
                .unwrap_or("en");
            base_css.push(build_paged_media_css(
                &standalone_opts,
                lang,
                cfg.inline_footnotes,
            ));
        }
    }
    let base_css_refs: Vec<&str> = base_css.iter().map(String::as_str).collect();
    let render_opts = RenderOptions {
        heading_ids: HeadingIds::Docs,
        footnotes: if cfg.inline_footnotes {
            FootnoteMode::InlinePaged
        } else {
            FootnoteMode::Endnotes
        },
        sectionize: cfg.sectionize,
        highlight_code: cfg.highlight,
        allow_safe_html: cfg.allow_safe_html,
        ..RenderOptions::default()
    };
    let manifest_lang = manifest.in_language.clone();

    render_webpub_manifest_file_with_transform_and_prepress(
        &canon_manifest,
        &base_css_refs,
        css_refs,
        fonts,
        &cfg.pdf,
        &cfg.pdf_metadata,
        &cfg.prepress,
        |url, _path, raw| {
            if is_markdown_path(url) {
                let ch =
                    render_markdown_chapter_html(raw, &render_opts, None, manifest_lang.as_deref())
                        .map_err(sorane_typeset::TypesetError::WebPub)?;
                Ok(ch.html)
            } else {
                Ok(raw.to_owned())
            }
        },
    )
    .map_err(|e| e.to_string())
}

struct LoadedProject<'a> {
    project_dir: &'a Path,
    canon_dir: PathBuf,
    pub_cfg: sorane_mark::PublicationConfig,
    standalone_opts: StandaloneOptions,
    render_opts: RenderOptions,
    theme: Option<Theme>,
    pub_theme_css: Option<String>,
    prepress: Option<WebPubPrepress>,
}

fn load_project_config<'a>(
    input_path: &'a Path,
    cfg: &CliConfig,
    epub_mode: bool,
) -> Result<LoadedProject<'a>, String> {
    let (project_dir, toml_path) = if input_path.is_dir() {
        (input_path, input_path.join("sorane-mark.toml"))
    } else {
        let d = input_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        (d, input_path.to_path_buf())
    };
    let canon_dir = fs::canonicalize(project_dir).map_err(|e| {
        format!(
            "failed to resolve project directory {}: {e}",
            project_dir.display()
        )
    })?;
    let toml_rel = toml_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid config filename: {}", toml_path.display()))?;
    let canon_toml = resolve_contained_file_under(&canon_dir, project_dir, toml_rel, "config")
        .map_err(|e| e.to_string())?;
    let toml_text = read_bounded_string_cli(&canon_toml, MAX_CLI_TEXT_BYTES, "config")?;
    let (stripped_toml, prepress) = parse_and_strip_toml_prepress(&toml_text);
    let project = ProjectConfig::from_toml(&stripped_toml).map_err(|e| e.to_string())?;
    let pub_cfg = project
        .publication
        .ok_or_else(|| "sorane-mark.toml is missing [publication] section".to_owned())?;
    if pub_cfg.entries.is_empty() {
        return Err("[publication].entries in sorane-mark.toml is empty".to_owned());
    }
    if pub_cfg.entries.len() > MAX_CLI_PROJECT_ENTRIES {
        return Err(format!(
            "[publication].entries exceeds {MAX_CLI_PROJECT_ENTRIES} entry limit"
        ));
    }

    let had_options = project.options.is_some();
    let mut render_opts = project.options.unwrap_or_default();
    if !had_options {
        render_opts.heading_ids = HeadingIds::Docs;
    }
    if epub_mode {
        render_opts.footnotes = FootnoteMode::Endnotes;
    } else if pub_cfg.inline_footnotes || cfg.inline_footnotes {
        render_opts.footnotes = FootnoteMode::InlinePaged;
    }
    if pub_cfg.sectionize || cfg.sectionize {
        render_opts.sectionize = true;
    }
    if pub_cfg.allow_safe_html || cfg.allow_safe_html {
        render_opts.allow_safe_html = true;
    }
    if cfg.highlight {
        render_opts.highlight_code = true;
    }

    let theme = if let Some(theme_path) = project.theme.as_deref()
        && theme_path != "auto"
        && (theme_path.to_ascii_lowercase().ends_with(".yaml")
            || theme_path.to_ascii_lowercase().ends_with(".yml"))
    {
        let resolved =
            resolve_contained_file_under(&canon_dir, project_dir, theme_path, "theme YAML")
                .map_err(|e| e.to_string())?;
        let yaml = read_bounded_string_cli(&resolved, MAX_CLI_TEXT_BYTES, "theme")?;
        Some(Theme::from_yaml(&yaml).map_err(|e| format!("invalid theme YAML: {e}"))?)
    } else {
        None
    };

    let pub_theme_css = if let Some(theme_path) = pub_cfg.theme.as_deref()
        && theme_path.to_ascii_lowercase().ends_with(".css")
    {
        let resolved =
            resolve_contained_file_under(&canon_dir, project_dir, theme_path, "publication CSS")
                .map_err(|e| e.to_string())?;
        Some(resolve_css_imports_from_file(&resolved, &canon_dir).map_err(|e| e.to_string())?)
    } else {
        None
    };

    let standalone_opts = project.standalone.unwrap_or_default();
    Ok(LoadedProject {
        project_dir,
        canon_dir,
        pub_cfg,
        standalone_opts,
        render_opts,
        theme,
        pub_theme_css,
        prepress,
    })
}

fn run_project_config_mode(
    input_path: &Path,
    cfg: &CliConfig,
    css_refs: &[&str],
    fonts: &FontBundle,
) -> Result<(FragmentTree, Vec<u8>), String> {
    let LoadedProject {
        project_dir,
        canon_dir,
        pub_cfg,
        mut standalone_opts,
        render_opts,
        theme,
        pub_theme_css,
        prepress,
    } = load_project_config(input_path, cfg, false)?;
    if let Some(title) = &pub_cfg.title {
        standalone_opts.title = Some(title.clone());
    }
    if let Some(lang) = &pub_cfg.lang {
        standalone_opts.lang = Some(lang.clone());
    }
    if let Some(size) = &pub_cfg.size {
        standalone_opts.page_size = Some(size.clone());
    }
    if let Some(margin) = &pub_cfg.margin {
        standalone_opts.page_margin = Some(margin.clone());
    }
    if pub_cfg.writing_mode != WritingMode::default() {
        standalone_opts.writing_mode = pub_cfg.writing_mode;
    }
    standalone_opts.spread |= pub_cfg.spread;
    standalone_opts.target_counter_pages |= pub_cfg.target_counter_pages;
    standalone_opts.paged_footnotes_css |= pub_cfg.inline_footnotes;
    standalone_opts.heading_numbers |= pub_cfg.heading_numbers;
    standalone_opts.heading_number_depth = pub_cfg.heading_number_depth;
    if let Some(style) = &pub_cfg.heading_number_style {
        standalone_opts.heading_number_style = Some(style.clone());
    }
    if let Some(style) = &pub_cfg.chapter_counter_style {
        standalone_opts.chapter_counter_style = Some(style.clone());
    }
    if let Some(style) = &pub_cfg.appendix_counter_style {
        standalone_opts.appendix_counter_style = Some(style.clone());
    }
    standalone_opts.frontmatter_roman_pages |= pub_cfg.frontmatter_roman_pages;

    if let Some(size) = &cfg.page_size {
        standalone_opts.page_size = Some(size.clone());
    }
    if let Some(margin) = &cfg.page_margin {
        standalone_opts.page_margin = Some(margin.clone());
    }
    if let Some(mode) = cfg.writing_mode {
        standalone_opts.writing_mode = mode;
    }
    if cfg.spread {
        standalone_opts.spread = true;
    }
    if cfg.target_counter_pages {
        standalone_opts.target_counter_pages = true;
    }
    if cfg.heading_numbers {
        standalone_opts.heading_numbers = true;
    }
    if let Some(d) = cfg.heading_number_depth {
        standalone_opts.heading_number_depth = d;
    }
    if let Some(style) = &cfg.heading_number_style {
        standalone_opts.heading_number_style = Some(style.clone());
    }
    if cfg.frontmatter_roman_pages {
        standalone_opts.frontmatter_roman_pages = true;
    }
    if cfg.inline_footnotes {
        standalone_opts.paged_footnotes_css = true;
    }
    if let Some(p) = cfg.profile {
        let mut settings = Settings::new(p);
        settings.writing_mode = cfg.writing_mode;
        standalone_opts.typesetting = Some(settings);
    }
    standalone_opts.print_styles = !cfg.no_print_styles;

    let lang = standalone_opts
        .lang
        .as_deref()
        .or(pub_cfg.lang.as_deref())
        .or(cfg.pdf.lang.as_deref())
        .unwrap_or("en");

    let mut reading_order: Vec<WebPubLink> = Vec::with_capacity(pub_cfg.entries.len() + 1);
    let mut chapters: Vec<(String, String)> = Vec::with_capacity(pub_cfg.entries.len() + 1);
    let mut toc_chapters: Vec<PublicationTocChapter> = Vec::with_capacity(pub_cfg.entries.len());
    let mut explicit_toc_slot: Option<usize> = None;
    let mut theme_css: Option<String> = None;
    let mut has_toc_entry = false;

    let mut total_chapter_bytes = 0usize;
    for entry in &pub_cfg.entries {
        if entry.trim() == TOC_ENTRY_PLACEHOLDER {
            if explicit_toc_slot.is_none() {
                explicit_toc_slot = Some(chapters.len());
            }
            continue;
        }
        if let Some(fname) = Path::new(entry).file_name().and_then(|n| n.to_str())
            && (fname.eq_ignore_ascii_case("toc.md") || fname.eq_ignore_ascii_case("toc.html"))
        {
            has_toc_entry = true;
        }
        let chapter_path =
            resolve_contained_file_under(&canon_dir, project_dir, entry, "publication entry")
                .map_err(|e| e.to_string())?;
        let raw_text = read_bounded_string_cli(&chapter_path, MAX_CLI_TEXT_BYTES, "entry")?;
        total_chapter_bytes = total_chapter_bytes.saturating_add(raw_text.len());
        if total_chapter_bytes > MAX_CLI_TOTAL_CHAPTER_BYTES {
            return Err(format!(
                "publication entries exceed {MAX_CLI_TOTAL_CHAPTER_BYTES} byte cumulative limit"
            ));
        }
        let (raw_html, extracted_title, ch_matter, include_in_toc, toc_headings) =
            if is_markdown_path(entry) {
                let ch = render_markdown_chapter_html(
                    &raw_text,
                    &render_opts,
                    theme.as_ref(),
                    Some(lang),
                )?;
                if theme_css.is_none() {
                    theme_css = ch.theme_css;
                }
                let inc = should_include_chapter_in_toc(entry, &ch.raw_body_html, &ch.chapter_meta);
                let headings = extract_toc_headings(&ch.raw_body_html, &ch.headings);
                (ch.html, ch.title, ch.chapter_meta.matter, inc, headings)
            } else {
                let parsed = sorane_typeset::dom::parse_html(&raw_text);
                let title = parsed.title();
                (raw_text, title, None, true, Vec::new())
            };
        let chapter_dir = chapter_path.parent().unwrap_or(project_dir);
        let html = inline_local_images_in_html(&raw_html, chapter_dir, &canon_dir);
        let title = extracted_title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                Path::new(entry)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(entry)
                    .to_owned()
            });
        reading_order.push(WebPubLink {
            url: entry.clone(),
            name: Some(title.clone()),
            rel: Vec::new(),
            page_break_before: None,
        });
        toc_chapters.push(PublicationTocChapter {
            url: entry.clone(),
            title,
            rel: None,
            matter: ch_matter,
            include_in_toc,
            headings: toc_headings,
        });
        chapters.push((entry.clone(), html));
    }

    if pub_cfg.toc && !has_toc_entry {
        let toc_title = pub_cfg
            .toc_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                if lang.to_ascii_lowercase().starts_with("ja") {
                    "目次"
                } else {
                    "Table of Contents"
                }
            });
        let mut toc_html = generate_publication_toc_html(
            toc_title,
            lang,
            &toc_chapters,
            &[],
            standalone_opts.writing_mode,
            pub_cfg.toc_depth,
        );
        let insert_idx = explicit_toc_slot
            .unwrap_or_else(|| find_auto_toc_insert_index(&toc_chapters))
            .min(chapters.len());
        let before_main = !toc_chapters[..insert_idx]
            .iter()
            .any(|c| c.matter.as_deref() == Some("main"));
        if standalone_opts.frontmatter_roman_pages && before_main {
            toc_html = toc_html.replacen(
                "<head>",
                "<head>\n<meta name=\"sorane.matter\" content=\"front\">",
                1,
            );
        }
        reading_order.insert(
            insert_idx,
            WebPubLink {
                url: "__sorane_toc__.html".to_owned(),
                name: Some(toc_title.to_owned()),
                rel: vec!["contents".to_owned()],
                page_break_before: None,
            },
        );
        chapters.insert(insert_idx, ("__sorane_toc__.html".to_owned(), toc_html));
    }

    let manifest = WebPubManifest {
        name: pub_cfg
            .title
            .clone()
            .or_else(|| standalone_opts.title.clone()),
        in_language: Some(lang.to_owned()),
        reading_progression: Some(match standalone_opts.writing_mode {
            WritingMode::Vertical => "rtl".to_owned(),
            #[allow(unreachable_patterns)]
            _ => "ltr".to_owned(),
        }),
        reading_order,
        resources: Vec::new(),
        prepress,
    };

    let mut merged_css: Vec<String> = Vec::new();
    if !cfg.no_print_styles {
        merged_css.push(build_shared_publication_css(
            theme_css.as_deref(),
            &standalone_opts,
            lang,
        ));
    }
    if let Some(css) = pub_theme_css {
        merged_css.push(css);
    }
    for css in css_refs {
        merged_css.push((*css).to_owned());
    }
    let merged_css_refs: Vec<&str> = merged_css.iter().map(String::as_str).collect();

    let mut effective_meta = cfg.pdf_metadata.clone();
    if effective_meta.authors.is_empty()
        && let Some(author) = pub_cfg.author.clone()
    {
        effective_meta.authors.push(author);
    }

    render_webpub_chapters_to_pdf_with_prepress(
        &manifest,
        &chapters,
        &merged_css_refs,
        fonts,
        &cfg.pdf,
        &effective_meta,
        &cfg.prepress,
    )
    .map_err(|e| e.to_string())
}

fn read_input_text(input: &str) -> Result<String, String> {
    if input == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .take(MAX_CLI_TEXT_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| format!("failed to read stdin: {e}"))?;
        if bytes.len() as u64 > MAX_CLI_TEXT_BYTES {
            return Err(format!("stdin exceeds {MAX_CLI_TEXT_BYTES} byte limit"));
        }
        String::from_utf8(bytes).map_err(|e| format!("stdin is not valid UTF-8: {e}"))
    } else {
        read_bounded_string_cli(Path::new(input), MAX_CLI_TEXT_BYTES, "input")
    }
}

fn write_output(out: &str, bytes: &[u8]) -> Result<(), String> {
    if out == "-" {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(bytes)
            .map_err(|e| format!("failed to write PDF to stdout: {e}"))?;
        stdout
            .flush()
            .map_err(|e| format!("failed to flush stdout: {e}"))
    } else {
        fs::write(out, bytes).map_err(|e| format!("failed to write PDF to {out}: {e}"))
    }
}

fn unresolved_fragments<'a>(page: &'a PageFragment, tree: &FragmentTree) -> BTreeSet<&'a str> {
    page.items
        .iter()
        .filter_map(|item| {
            let DrawItem::TextRun {
                href: Some(href), ..
            } = &item.item
            else {
                return None;
            };
            let id = href.strip_prefix('#')?;
            (!tree.anchors.contains_key(id)).then_some(id)
        })
        .collect()
}

fn write_layout_report(
    path: Option<&Path>,
    tree: &FragmentTree,
    profile: Option<&str>,
) -> Result<(), String> {
    let pages: Vec<_> = tree
        .pages
        .iter()
        .map(|page| {
            let content_items = page
                .items
                .iter()
                .filter(|item| {
                    !matches!(
                        item.tag,
                        SemanticTag::Artifact
                            | SemanticTag::StructuredTableCell(TableCellTag { repeated: true, .. })
                    )
                })
                .count();
            serde_json::json!({
                "page": page.page_number,
                "display_page": page.display_page_number,
                "name": page.page_name,
                "size_pt": page.size,
                "content_items": content_items,
                "unresolved_fragments": unresolved_fragments(page, tree),
            })
        })
        .collect();
    let report = serde_json::json!({
        "version": 1, "profile":profile, "diagnostics":tree.diagnostics,
        "pages": pages,
        "outlines": tree.outlines,
        "anchors": tree.anchors,
        "convergence": tree.convergence,
    });
    let json = serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?;
    let Some(path) = path else {
        return write_output("-", &json);
    };
    fs::write(path, json).map_err(|error| {
        format!(
            "failed to write layout report to {}: {error}",
            path.display()
        )
    })
}

fn load_epub_cover_asset(path: &Path) -> Result<EpubAsset, String> {
    const MAX_COVER_BYTES: u64 = 16 * 1024 * 1024;
    let file = fs::File::open(path)
        .map_err(|e| format!("failed to open --cover {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat --cover {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("--cover {} is not a regular file", path.display()));
    }
    if meta.len() > MAX_COVER_BYTES {
        return Err(format!(
            "--cover {} exceeds 16 MiB limit ({} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let mut buf = Vec::new();
    file.take(MAX_COVER_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read --cover {}: {e}", path.display()))?;
    if buf.is_empty() || buf.len() as u64 > MAX_COVER_BYTES {
        return Err(format!(
            "--cover {} must be non-empty and at most 16 MiB",
            path.display()
        ));
    }
    let (ext, mime) = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => ("png", "image/png"),
        Some("jpg" | "jpeg") => ("jpg", "image/jpeg"),
        Some("webp") => ("webp", "image/webp"),
        Some("svg") => ("svg", "image/svg+xml"),
        Some("gif") => ("gif", "image/gif"),
        other => {
            return Err(format!(
                "unsupported --cover image extension {other:?}; expected png, jpg, jpeg, webp, gif, or svg"
            ));
        }
    };
    Ok(EpubAsset::new(format!("images/cover.{ext}"), mime, buf))
}

fn build_cli_epub_options(cfg: &CliConfig) -> Result<EpubOptions, String> {
    let mut opts = EpubOptions::from_pdf_options_and_metadata(&cfg.pdf, &cfg.pdf_metadata);
    if let Some(wm) = cfg.epub_writing_mode {
        opts.writing_mode = wm;
    }
    opts.publisher = cfg.epub_publisher.clone();
    opts.rights = cfg.epub_rights.clone();
    opts.modified = cfg.epub_modified.clone();
    opts.include_ncx = !cfg.epub_no_ncx;
    opts.include_base_css = !cfg.epub_no_base_css;
    if let Some(ref cover_path) = cfg.epub_cover {
        opts.cover_image = Some(load_epub_cover_asset(cover_path)?);
    }
    Ok(opts)
}

fn run_epub_webpub_mode(
    cfg: &CliConfig,
    css_refs: &[&str],
    epub_opts: &EpubOptions,
) -> Result<Vec<u8>, String> {
    let input_path = Path::new(&cfg.input);
    let (dir, manifest_path) = if input_path.is_dir() {
        (input_path, input_path.join("publication.json"))
    } else {
        let d = input_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        (d, input_path.to_path_buf())
    };
    let canon_dir = fs::canonicalize(dir).map_err(|e| {
        format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        )
    })?;
    let manifest_rel = manifest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid manifest filename: {}", manifest_path.display()))?;
    let canon_manifest = resolve_contained_file_under(&canon_dir, dir, manifest_rel, "manifest")
        .map_err(|e| e.to_string())?;
    let manifest_text = read_bounded_string_cli(&canon_manifest, MAX_CLI_TEXT_BYTES, "manifest")?;
    let manifest = parse_webpub_manifest(&manifest_text).map_err(|e| e.to_string())?;
    let manifest_lang = manifest.in_language.clone();

    let render_opts = RenderOptions {
        heading_ids: HeadingIds::Docs,
        footnotes: FootnoteMode::Endnotes,
        sectionize: cfg.sectionize,
        highlight_code: cfg.highlight,
        allow_safe_html: cfg.allow_safe_html,
        ..RenderOptions::default()
    };

    render_webpub_manifest_file_to_epub_with_transform(
        &canon_manifest,
        &[],
        css_refs,
        epub_opts,
        |url, _path, raw| {
            if is_markdown_path(url) {
                let ch =
                    render_markdown_chapter_html(raw, &render_opts, None, manifest_lang.as_deref())
                        .map_err(sorane_typeset::TypesetError::EpubEncode)?;
                Ok(ch.html)
            } else {
                Ok(raw.to_owned())
            }
        },
    )
    .map_err(|e| e.to_string())
}

fn run_epub_project_config_mode(
    cfg: &CliConfig,
    css_refs: &[&str],
    base_epub_opts: &EpubOptions,
) -> Result<Vec<u8>, String> {
    let input_path = Path::new(&cfg.input);
    let LoadedProject {
        project_dir,
        canon_dir,
        pub_cfg,
        standalone_opts,
        render_opts,
        theme,
        pub_theme_css,
        prepress: _,
    } = load_project_config(input_path, cfg, true)?;
    let lang = pub_cfg
        .lang
        .as_deref()
        .or(standalone_opts.lang.as_deref())
        .or(cfg.pdf.lang.as_deref())
        .unwrap_or("en");

    let effective_mark_wm = cfg.writing_mode.unwrap_or_else(|| {
        if pub_cfg.writing_mode != WritingMode::default() {
            pub_cfg.writing_mode
        } else {
            standalone_opts.writing_mode
        }
    });

    let mut reading_order: Vec<WebPubLink> = Vec::with_capacity(pub_cfg.entries.len());
    let mut chapters: Vec<(String, String)> = Vec::with_capacity(pub_cfg.entries.len());
    let mut theme_css: Option<String> = None;

    let mut total_chapter_bytes = 0usize;
    for entry in &pub_cfg.entries {
        if entry.trim() == TOC_ENTRY_PLACEHOLDER {
            continue;
        }
        let chapter_path =
            resolve_contained_file_under(&canon_dir, project_dir, entry, "publication entry")
                .map_err(|e| e.to_string())?;
        let raw_text = read_bounded_string_cli(&chapter_path, MAX_CLI_TEXT_BYTES, "entry")?;
        total_chapter_bytes = total_chapter_bytes.saturating_add(raw_text.len());
        if total_chapter_bytes > MAX_CLI_TOTAL_CHAPTER_BYTES {
            return Err(format!(
                "publication entries exceed {MAX_CLI_TOTAL_CHAPTER_BYTES} byte cumulative limit"
            ));
        }
        let (raw_html, extracted_title) = if is_markdown_path(entry) {
            let ch =
                render_markdown_chapter_html(&raw_text, &render_opts, theme.as_ref(), Some(lang))?;
            if theme_css.is_none() {
                theme_css = ch.theme_css;
            }
            (ch.html, ch.title)
        } else {
            let parsed = sorane_typeset::dom::parse_html(&raw_text);
            let title = parsed.title();
            (raw_text, title)
        };
        let chapter_dir = chapter_path.parent().unwrap_or(project_dir);
        let html = inline_local_images_in_html(&raw_html, chapter_dir, &canon_dir);
        let title = extracted_title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                Path::new(entry)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(entry)
                    .to_owned()
            });
        reading_order.push(WebPubLink {
            url: entry.clone(),
            name: Some(title),
            rel: Vec::new(),
            page_break_before: None,
        });
        chapters.push((entry.clone(), html));
    }

    let manifest = WebPubManifest {
        name: pub_cfg
            .title
            .clone()
            .or_else(|| standalone_opts.title.clone()),
        in_language: Some(lang.to_owned()),
        reading_progression: Some(match effective_mark_wm {
            WritingMode::Vertical => "rtl".to_owned(),
            #[allow(unreachable_patterns)]
            _ => "ltr".to_owned(),
        }),
        reading_order,
        resources: Vec::new(),
        prepress: None,
    };

    let mut merged_css: Vec<String> = Vec::new();
    if let Some(css) = theme_css {
        merged_css.push(css);
    }
    if let Some(css) = pub_theme_css {
        merged_css.push(css);
    }
    for css in css_refs {
        merged_css.push((*css).to_owned());
    }
    let merged_css_refs: Vec<&str> = merged_css.iter().map(String::as_str).collect();

    let mut epub_opts = base_epub_opts.clone();
    if epub_opts.authors.is_empty()
        && let Some(author) = pub_cfg.author.clone()
    {
        epub_opts.authors.push(author);
    }
    if epub_opts.toc_title.is_none() {
        epub_opts.toc_title = pub_cfg.toc_title.clone();
    }
    if epub_opts.writing_mode == EpubWritingMode::Auto && effective_mark_wm == WritingMode::Vertical
    {
        epub_opts.writing_mode = EpubWritingMode::VerticalRl;
    }

    render_webpub_chapters_to_epub(&manifest, &chapters, &merged_css_refs, &epub_opts)
        .map_err(|e| e.to_string())
}

fn run_epub_output(cfg: &CliConfig, mode: InputMode, css_refs: &[&str]) -> Result<Vec<u8>, String> {
    if cfg.check || cfg.dump_ir.is_some() || cfg.layout_report.is_some() || cfg.audit_glyphs {
        return Err(
            "check, --dump-ir, --layout-report, and --audit-glyphs are only supported for PDF output"
                .to_owned(),
        );
    }
    let mut epub_opts = build_cli_epub_options(cfg)?;
    match mode {
        InputMode::Catalog => {
            Err("EPUB output is not supported for --from catalog (use PDF output)".to_owned())
        }
        InputMode::WebPub => run_epub_webpub_mode(cfg, css_refs, &epub_opts),
        InputMode::ProjectConfig => run_epub_project_config_mode(cfg, css_refs, &epub_opts),
        InputMode::Html | InputMode::Legislation | InputMode::Markdown => {
            let source = read_input_text(&cfg.input)?;
            let html = match mode {
                InputMode::Legislation => sorane_mark::legislation::render_with_profile(
                    &source,
                    cfg.part.as_deref(),
                    cfg.profile,
                    cfg.writing_mode,
                )?,
                InputMode::Markdown => {
                    let render_opts = RenderOptions {
                        heading_ids: HeadingIds::Docs,
                        footnotes: FootnoteMode::Endnotes,
                        sectionize: cfg.sectionize,
                        highlight_code: cfg.highlight,
                        allow_safe_html: cfg.allow_safe_html,
                        ..RenderOptions::default()
                    };
                    let mut standalone_opts = StandaloneOptions {
                        print_styles: false,
                        writing_mode: cfg.writing_mode.unwrap_or_default(),
                        typesetting: cfg.profile.map(Settings::new),
                        include_title_page: cfg.title_page,
                        ..StandaloneOptions::default()
                    };
                    let rendered = sorane_mark::Renderer::with_options(&render_opts)
                        .render(&source)
                        .map_err(|e| format!("failed to render Markdown: {e}"))?;
                    if let Some(ref meta) = rendered.document.metadata {
                        Settings::from_metadata(meta)?;
                        standalone_opts.apply_metadata(meta);
                    }
                    if let Some(wm) = cfg.writing_mode {
                        standalone_opts.writing_mode = wm;
                    }
                    if epub_opts.writing_mode == EpubWritingMode::Auto
                        && standalone_opts.writing_mode == WritingMode::Vertical
                    {
                        epub_opts.writing_mode = EpubWritingMode::VerticalRl;
                    }
                    enhance_markdown_figures(&rendered.standalone_html(&standalone_opts))
                }
                InputMode::Html => source,
                InputMode::WebPub | InputMode::ProjectConfig | InputMode::Catalog => unreachable!(),
            };
            let html = if cfg.input != "-" {
                let input_dir = Path::new(&cfg.input)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if let Ok(canon_root) = fs::canonicalize(input_dir) {
                    inline_local_images_in_html(&html, input_dir, &canon_root)
                } else {
                    html
                }
            } else {
                html
            };
            render_html_to_epub(&html, css_refs, &epub_opts).map_err(|e| e.to_string())
        }
    }
}

fn run() -> Result<(), String> {
    let Some(cfg) = parse_args(env::args_os().skip(1))? else {
        return Ok(());
    };
    let output_format = detect_output_format(&cfg);

    let mut owned_css: Vec<String> = Vec::with_capacity(cfg.extra_css.len());
    let mode = detect_mode(&cfg.input, cfg.mode);
    let mut profile = cfg.profile.map(|p| p.name().to_string());
    if matches!(mode, InputMode::Html | InputMode::WebPub)
        && let Some(p) = cfg.profile
    {
        let mut settings = Settings::new(p);
        settings.writing_mode = cfg.writing_mode;
        owned_css.push(settings.css());
    }
    for css_path in &cfg.extra_css {
        let css_dir = css_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let canon_root = fs::canonicalize(css_dir)
            .map_err(|e| format!("failed to resolve CSS directory {}: {e}", css_dir.display()))?;
        let text =
            resolve_css_imports_from_file(css_path, &canon_root).map_err(|e| e.to_string())?;
        owned_css.push(text);
    }
    let css_refs: Vec<&str> = owned_css.iter().map(String::as_str).collect();

    if cfg.part.is_some() && mode != InputMode::Legislation {
        return Err("--part requires legislation input".into());
    }

    if output_format == OutputFormat::Epub {
        let epub_bytes = run_epub_output(&cfg, mode, &css_refs)?;
        return write_output(&cfg.out, &epub_bytes);
    }

    let fonts = load_fonts(&cfg)?;
    let (tree, pdf_bytes) = match mode {
        InputMode::Catalog => {
            let source = read_input_text(&cfg.input)?;
            let doc = parse_catalog_json(&source).map_err(|e| e.to_string())?;
            let tree = paginate_catalog(&doc, &fonts).map_err(|e| e.to_string())?;
            let mut effective_pdf = cfg.pdf.clone();
            if effective_pdf.title.is_none() {
                let normalized_title = doc.title.split_whitespace().collect::<Vec<_>>().join(" ");
                effective_pdf.title = Some(normalized_title);
            }
            if effective_pdf.lang.is_none() {
                effective_pdf.lang = Some("ja".to_owned());
            }
            let pdf_bytes = if cfg.check {
                Vec::new()
            } else {
                render_pdf_with_prepress(
                    &tree,
                    &fonts,
                    &effective_pdf,
                    &cfg.pdf_metadata,
                    &cfg.prepress,
                )
                .map_err(|e| e.to_string())?
            };
            (tree, pdf_bytes)
        }
        InputMode::WebPub => run_webpub_mode(Path::new(&cfg.input), &cfg, &css_refs, &fonts)?,
        InputMode::ProjectConfig => {
            run_project_config_mode(Path::new(&cfg.input), &cfg, &css_refs, &fonts)?
        }
        InputMode::Html | InputMode::Legislation | InputMode::Markdown => {
            let source = read_input_text(&cfg.input)?;
            let html = match mode {
                InputMode::Legislation => sorane_mark::legislation::render_with_profile(
                    &source,
                    cfg.part.as_deref(),
                    cfg.profile,
                    cfg.writing_mode,
                )?,
                InputMode::Markdown => {
                    let render_opts = RenderOptions {
                        heading_ids: HeadingIds::Docs,
                        footnotes: if cfg.inline_footnotes {
                            FootnoteMode::InlinePaged
                        } else {
                            FootnoteMode::Endnotes
                        },
                        sectionize: cfg.sectionize,
                        highlight_code: cfg.highlight,
                        allow_safe_html: cfg.allow_safe_html,
                        ..RenderOptions::default()
                    };
                    let mut standalone_opts = StandaloneOptions {
                        print_styles: !cfg.no_print_styles,
                        page_size: cfg.page_size.clone(),
                        page_margin: cfg.page_margin.clone(),
                        writing_mode: cfg.writing_mode.unwrap_or_default(),
                        typesetting: cfg.profile.map(Settings::new),
                        spread: cfg.spread,
                        target_counter_pages: cfg.target_counter_pages,
                        heading_numbers: cfg.heading_numbers,
                        heading_number_style: cfg.heading_number_style.clone(),
                        frontmatter_roman_pages: cfg.frontmatter_roman_pages,
                        paged_footnotes_css: cfg.inline_footnotes,
                        include_title_page: cfg.title_page,
                        ..StandaloneOptions::default()
                    };
                    if let Some(d) = cfg.heading_number_depth {
                        standalone_opts.heading_number_depth = d;
                    }
                    let rendered = sorane_mark::Renderer::with_options(&render_opts)
                        .render(&source)
                        .map_err(|e| format!("failed to render Markdown: {e}"))?;
                    if let Some(ref meta) = rendered.document.metadata {
                        Settings::from_metadata(meta)?;
                        standalone_opts.apply_metadata(meta);
                    }
                    if let Some(mode) = cfg.writing_mode {
                        standalone_opts.writing_mode = mode;
                        if let Some(s) = &mut standalone_opts.typesetting {
                            s.writing_mode = Some(mode);
                        }
                    }
                    enhance_markdown_figures(&rendered.standalone_html(&standalone_opts))
                }
                InputMode::Html => source,
                InputMode::WebPub | InputMode::ProjectConfig | InputMode::Catalog => unreachable!(),
            };
            let html = if cfg.input != "-" {
                let input_dir = Path::new(&cfg.input)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if let Ok(canon_root) = fs::canonicalize(input_dir) {
                    inline_local_images_in_html(&html, input_dir, &canon_root)
                } else {
                    html
                }
            } else {
                html
            };
            let doc = prepare_document(&html, &css_refs);
            if let Some(name) = doc
                .box_tree
                .get(doc.box_tree.root)
                .style
                .custom_properties
                .get("--sorane-typesetting-profile")
            {
                profile = Some(name.trim().to_string());
            }
            let effective_fonts = fonts.effective_for_stylesheet(&doc.stylesheet);
            let tree = paginate_document(&doc, &effective_fonts).map_err(|e| e.to_string())?;
            let effective_pdf = cfg.pdf.clone().with_document_defaults(&doc);
            let effective_meta = cfg
                .pdf_metadata
                .clone()
                .with_fallback(&PdfMetadata::from_dom(&doc.dom));
            let pdf_bytes = if cfg.check {
                Vec::new()
            } else {
                render_pdf_with_prepress(
                    &tree,
                    &effective_fonts,
                    &effective_pdf,
                    &effective_meta,
                    &cfg.prepress,
                )
                .map_err(|e| e.to_string())?
            };
            (tree, pdf_bytes)
        }
    };

    if cfg.preflight || cfg.preflight_json.is_some() || cfg.preflight_html.is_some() {
        let report = if pdf_bytes.is_empty() {
            preflight_fragment_tree(&tree, &cfg.pdf, &cfg.prepress)
        } else {
            preflight_pdf(&tree, &pdf_bytes, &cfg.pdf, &cfg.prepress)
        };
        if let Some(ref json_path) = cfg.preflight_json {
            let json = serde_json::to_string_pretty(&report)
                .map_err(|e| format!("failed to serialize preflight report JSON: {e}"))?;
            fs::write(json_path, json).map_err(|e| {
                format!(
                    "failed to write preflight report to {}: {e}",
                    json_path.display()
                )
            })?;
        }
        if let Some(ref html_path) = cfg.preflight_html {
            let html = preflight_report_to_html(&report);
            fs::write(html_path, html).map_err(|e| {
                format!(
                    "failed to write HTML preflight certificate to {}: {e}",
                    html_path.display()
                )
            })?;
        }
        if cfg.preflight {
            eprintln!(
                "preflight ({}): {} ({} error(s), {} warning(s), max TAC {}%, pages {})",
                report.standard,
                if report.passed { "PASS" } else { "FAIL" },
                report.error_count,
                report.warning_count,
                report.max_tac_pct,
                report.page_count,
            );
            for f in &report.findings {
                let sev = match f.severity {
                    PreflightSeverity::Error => "ERROR",
                    PreflightSeverity::Warning => "WARN",
                    PreflightSeverity::Info => "INFO",
                };
                if let Some(p) = f.page {
                    eprintln!("  [{sev} {} p.{p}] {}", f.code, f.message);
                } else {
                    eprintln!("  [{sev} {}] {}", f.code, f.message);
                }
            }
        }
        if cfg.prepress.strict_preflight && !report.passed {
            return Err(format!(
                "prepress preflight failed with {} error(s)",
                report.error_count
            ));
        }
    }

    if cfg.book_plan || cfg.book_plan_json.is_some() {
        let sig_pages = cfg
            .prepress
            .imposition
            .as_ref()
            .and_then(|i| i.signature_pages)
            .unwrap_or(16);
        let plan = tree.analyze_book_structure(sig_pages);
        if let Some(ref json_path) = cfg.book_plan_json {
            let json = serde_json::to_string_pretty(&plan)
                .map_err(|e| format!("failed to serialize book plan JSON: {e}"))?;
            fs::write(json_path, json).map_err(|e| {
                format!(
                    "failed to write book plan JSON to {}: {e}",
                    json_path.display()
                )
            })?;
        }
        if cfg.book_plan {
            eprintln!(
                "book-plan: {} page(s), {} signature(s) x {}p (padding {}p, {} chapter(s), {} blank, {} short-page warning(s))",
                plan.total_pages,
                plan.signature_count,
                plan.signature_pages,
                plan.padding_pages_needed,
                plan.chapters.len(),
                plan.blank_pages.len(),
                plan.short_page_warnings.len(),
            );
            for ch in &plan.chapters {
                let parity = if ch.starts_on_recto { "recto" } else { "verso" };
                eprintln!(
                    "  [H{} p.{}-{} ({parity}, {}p)] {}",
                    ch.level, ch.start_page, ch.end_page, ch.page_count, ch.title
                );
            }
            for warn in &plan.short_page_warnings {
                eprintln!(
                    "  [SHORT p.{}] {} line(s) (near chapter end)",
                    warn.page, warn.line_count
                );
            }
        }
    }

    if let Some(ref old_path) = cfg.diff_against {
        let old_path_str = old_path.to_string_lossy();
        let old_tree = paginate_baseline_for_diff(&old_path_str, &cfg, &css_refs, &fonts)?;
        let (proof_tree, diff_report) = if cfg.diff_pdf.is_some() {
            let (proof, report) = build_revision_proof_tree(&old_tree, &tree);
            (Some(proof), report)
        } else {
            (None, diff_fragment_trees(&old_tree, &tree))
        };
        if let Some(path) = &cfg.diff_html {
            revision::write_review(path, &cfg, &old_tree, &tree, &diff_report)?;
        }
        drop(old_tree);
        if let Some(ref json_path) = cfg.diff_json {
            let json = serde_json::to_string_pretty(&diff_report)
                .map_err(|e| format!("failed to serialize diff report JSON: {e}"))?;
            fs::write(json_path, json).map_err(|e| {
                format!(
                    "failed to write diff report JSON to {}: {e}",
                    json_path.display()
                )
            })?;
        }
        if let (Some(diff_pdf_path), Some(proof_tree)) = (&cfg.diff_pdf, proof_tree) {
            let diff_pdf_bytes = render_pdf_with_prepress(
                &proof_tree,
                &fonts,
                &cfg.pdf,
                &cfg.pdf_metadata,
                &cfg.prepress,
            )
            .map_err(|e| format!("failed to render revision diff PDF: {e}"))?;
            fs::write(diff_pdf_path, &diff_pdf_bytes).map_err(|e| {
                format!(
                    "failed to write revision diff PDF to {}: {e}",
                    diff_pdf_path.display()
                )
            })?;
        }
        let total_added: usize = diff_report.pages.iter().map(|p| p.added).sum();
        let total_removed: usize = diff_report.pages.iter().map(|p| p.removed).sum();
        let total_modified: usize = diff_report.pages.iter().map(|p| p.modified).sum();
        eprintln!(
            "diff: {} (baseline {}p -> revised {}p, {} changed page(s): +{} -{} ~{})",
            if diff_report.identical {
                "IDENTICAL"
            } else {
                "CHANGED"
            },
            diff_report.old_page_count,
            diff_report.new_page_count,
            diff_report.changed_pages.len(),
            total_added,
            total_removed,
            total_modified,
        );
    }

    if let Some(ir_path) = &cfg.dump_ir {
        let json = serde_json::to_string_pretty(&tree)
            .map_err(|e| format!("failed to serialize FragmentTree JSON: {e}"))?;
        fs::write(ir_path, json)
            .map_err(|e| format!("failed to write IR to {}: {e}", ir_path.display()))?;
    }

    if cfg.audit_glyphs {
        let missing = tree.audit_missing_glyphs(&fonts);
        if missing.is_empty() {
            eprintln!(
                "glyph-audit: OK (0 missing glyphs across {} pages)",
                tree.pages.len()
            );
        } else {
            eprintln!(
                "glyph-audit: found {} missing (.notdef) glyph(s) across {} pages:",
                missing.len(),
                tree.pages.len()
            );
            for entry in missing.iter().take(100) {
                eprintln!(
                    "  p.{}: {} ({:?}) in {} (font#{}, face {}) context={:?}",
                    entry.page,
                    entry.codepoint,
                    entry.character,
                    entry.font_name,
                    entry.font_id,
                    entry.face_index,
                    entry.context,
                );
            }
            if missing.len() > 100 {
                eprintln!("  ... and {} more", missing.len() - 100);
            }
            if cfg.fail_on_missing_glyphs {
                return Err(format!(
                    "glyph audit failed: {} missing (.notdef) glyph(s) found",
                    missing.len()
                ));
            }
        }
    }

    if cfg.check || cfg.layout_report.is_some() {
        write_layout_report(cfg.layout_report.as_deref(), &tree, profile.as_deref())?;
    }
    if cfg.strict_layout {
        if let Some(issue) = tree.diagnostics.iter().find(|d| d.severity == "error") {
            return Err(format!(
                "{} on page {}: {}",
                issue.code, issue.page, issue.message
            ));
        }
        if !tree.convergence.converged {
            return Err("pagination did not converge".to_owned());
        }
        if let Some(page) = tree
            .pages
            .iter()
            .find(|page| !unresolved_fragments(page, &tree).is_empty())
        {
            return Err(format!("unresolved PDF link on page {}", page.page_number));
        }
    }
    if cfg.check {
        return Ok(());
    }
    write_output(&cfg.out, &pdf_bytes)
}

fn paginate_baseline_for_diff(
    baseline_path: &str,
    cfg: &CliConfig,
    css_refs: &[&str],
    fonts: &FontBundle,
) -> Result<FragmentTree, String> {
    let mode = detect_mode(baseline_path, cfg.mode);
    match mode {
        InputMode::Catalog => {
            let source = read_input_text(baseline_path)?;
            let doc = parse_catalog_json(&source).map_err(|e| e.to_string())?;
            paginate_catalog(&doc, fonts).map_err(|e| e.to_string())
        }
        InputMode::Html | InputMode::Legislation | InputMode::Markdown => {
            let source = read_input_text(baseline_path)?;
            let html = match mode {
                InputMode::Legislation => sorane_mark::legislation::render_with_profile(
                    &source,
                    cfg.part.as_deref(),
                    cfg.profile,
                    cfg.writing_mode,
                )?,
                InputMode::Markdown => {
                    let render_opts = RenderOptions {
                        heading_ids: HeadingIds::Docs,
                        footnotes: if cfg.inline_footnotes {
                            FootnoteMode::InlinePaged
                        } else {
                            FootnoteMode::Endnotes
                        },
                        sectionize: cfg.sectionize,
                        highlight_code: cfg.highlight,
                        allow_safe_html: cfg.allow_safe_html,
                        ..RenderOptions::default()
                    };
                    let mut standalone_opts = StandaloneOptions {
                        print_styles: !cfg.no_print_styles,
                        page_size: cfg.page_size.clone(),
                        page_margin: cfg.page_margin.clone(),
                        writing_mode: cfg.writing_mode.unwrap_or_default(),
                        typesetting: cfg.profile.map(Settings::new),
                        spread: cfg.spread,
                        target_counter_pages: cfg.target_counter_pages,
                        heading_numbers: cfg.heading_numbers,
                        heading_number_style: cfg.heading_number_style.clone(),
                        frontmatter_roman_pages: cfg.frontmatter_roman_pages,
                        paged_footnotes_css: cfg.inline_footnotes,
                        include_title_page: cfg.title_page,
                        ..StandaloneOptions::default()
                    };
                    if let Some(d) = cfg.heading_number_depth {
                        standalone_opts.heading_number_depth = d;
                    }
                    let rendered = sorane_mark::Renderer::with_options(&render_opts)
                        .render(&source)
                        .map_err(|e| format!("failed to render baseline Markdown: {e}"))?;
                    if let Some(ref meta) = rendered.document.metadata {
                        Settings::from_metadata(meta)?;
                        standalone_opts.apply_metadata(meta);
                    }
                    if let Some(wm) = cfg.writing_mode {
                        standalone_opts.writing_mode = wm;
                        if let Some(s) = &mut standalone_opts.typesetting {
                            s.writing_mode = Some(wm);
                        }
                    }
                    enhance_markdown_figures(&rendered.standalone_html(&standalone_opts))
                }
                InputMode::Html => source,
                _ => unreachable!(),
            };
            let html = if baseline_path != "-" {
                let input_dir = Path::new(baseline_path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if let Ok(canon_root) = fs::canonicalize(input_dir) {
                    inline_local_images_in_html(&html, input_dir, &canon_root)
                } else {
                    html
                }
            } else {
                html
            };
            let doc = prepare_document(&html, css_refs);
            let effective_fonts = fonts.effective_for_stylesheet(&doc.stylesheet);
            paginate_document(&doc, &effective_fonts).map_err(|e| e.to_string())
        }
        InputMode::WebPub => {
            run_webpub_mode(Path::new(baseline_path), cfg, css_refs, fonts).map(|(tree, _)| tree)
        }
        InputMode::ProjectConfig => {
            run_project_config_mode(Path::new(baseline_path), cfg, css_refs, fonts)
                .map(|(tree, _)| tree)
        }
    }
}

fn strip_toml_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'"') if b == b'\\' && i + 1 < bytes.len() => i += 2,
            Some(q) if b == q => {
                quote = None;
                i += 1;
            }
            Some(_) => i += 1,
            None if b == b'"' || b == b'\'' => {
                quote = Some(b);
                i += 1;
            }
            None if b == b'#' => return &line[..i],
            None => i += 1,
        }
    }
    line
}

fn parse_toml_string_value(raw: &str) -> Option<String> {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next()? {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    _ => return None,
                }
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }
    if let Some(inner) = s.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return Some(inner.to_owned());
    }
    None
}

fn parse_and_strip_toml_prepress(toml_text: &str) -> (String, Option<WebPubPrepress>) {
    let mut stripped = String::with_capacity(toml_text.len());
    let mut in_prepress = false;
    let mut saw_prepress = false;
    let mut prepress = WebPubPrepress::default();

    for line in toml_text.split_inclusive('\n') {
        let clean = strip_toml_inline_comment(line.trim_end_matches(['\r', '\n'])).trim();
        if let Some(inner) = clean.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let table_name = inner.trim();
            if table_name == "prepress" {
                in_prepress = true;
                saw_prepress = true;
                continue;
            }
            in_prepress = false;
        }
        if !in_prepress {
            stripped.push_str(line);
            continue;
        }
        let Some((raw_k, raw_v)) = clean.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        let val = raw_v.trim();
        match key {
            "bleed" => prepress.bleed = parse_toml_string_value(val),
            "marks" => prepress.marks = parse_toml_string_value(val),
            "marks_style" => prepress.marks_style = parse_toml_string_value(val),
            "imposition" => prepress.imposition = parse_toml_string_value(val),
            "binding" => prepress.binding = parse_toml_string_value(val),
            "signature_pages" => {
                prepress.signature_pages = val.replace('_', "").parse::<u16>().ok();
            }
            "collation_marks" => {
                if let Ok(b) = val.parse::<bool>() {
                    prepress.collation_marks = b;
                }
            }
            "color_bars" => {
                if let Ok(b) = val.parse::<bool>() {
                    prepress.color_bars = b;
                }
            }
            "page_info" => {
                if let Ok(b) = val.parse::<bool>() {
                    prepress.page_info = b;
                }
            }
            "pdf_standard" => prepress.pdf_standard = parse_toml_string_value(val),
            "cmyk_profile" => prepress.cmyk_profile = parse_toml_string_value(val),
            "output_intent_name" => prepress.output_intent_name = parse_toml_string_value(val),
            "convert_rgb_to_cmyk" => {
                if let Ok(b) = val.parse::<bool>() {
                    prepress.convert_rgb_to_cmyk = b;
                }
            }
            "overprint_black_text" => {
                prepress.overprint_black_text = val.parse::<bool>().ok();
            }
            _ => {}
        }
    }

    (stripped, saw_prepress.then_some(prepress))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod prepress_toml_tests {
    use super::*;

    #[test]
    fn parses_and_strips_prepress_section_for_mark_14_compat() {
        let toml = r#"
[publication]
title = "Parity Book"
entries = ["ch1.md"]

[prepress]
bleed = "3mm" # offset bleed
marks = 'crop cross'
marks_style = "japanese"
imposition = "booklet"
binding = "right"
signature_pages = 16
collation_marks = true
color_bars = true
page_info = true
pdf_standard = "pdfx-4"
cmyk_profile = "profiles/japan.icc"
output_intent_name = "Japan Color 2011 Coated"
convert_rgb_to_cmyk = true
overprint_black_text = false

[standalone]
page_size = "A5"
"#;
        let (stripped, prepress_opt) = parse_and_strip_toml_prepress(toml);
        assert!(!stripped.contains("[prepress]"));
        let project = ProjectConfig::from_toml(&stripped).expect("ProjectConfig parses stripped");
        assert_eq!(
            project.publication.unwrap().title.as_deref(),
            Some("Parity Book")
        );
        let prepress = prepress_opt.expect("parsed [prepress]");
        assert_eq!(prepress.bleed.as_deref(), Some("3mm"));
        assert_eq!(prepress.marks.as_deref(), Some("crop cross"));
        assert_eq!(prepress.marks_style.as_deref(), Some("japanese"));
        assert_eq!(prepress.imposition.as_deref(), Some("booklet"));
        assert_eq!(prepress.binding.as_deref(), Some("right"));
        assert_eq!(prepress.signature_pages, Some(16));
        assert!(prepress.collation_marks);
        assert!(prepress.color_bars);
        assert!(prepress.page_info);
        assert_eq!(prepress.pdf_standard.as_deref(), Some("pdfx-4"));
        assert_eq!(prepress.cmyk_profile.as_deref(), Some("profiles/japan.icc"));
        assert_eq!(
            prepress.output_intent_name.as_deref(),
            Some("Japan Color 2011 Coated")
        );
        assert!(prepress.convert_rgb_to_cmyk);
        assert_eq!(prepress.overprint_black_text, Some(false));
        assert_eq!(
            prepress.to_page_css().as_deref(),
            Some("@page { bleed: 3mm; marks: crop cross; }\n")
        );
    }

    #[test]
    fn project_config_prepress_emits_trimbox_and_bleedbox() {
        let toml = r#"
[publication]
title = "Prepress PDF"
entries = ["ch1.md"]
size = "A5"
margin = "15mm"

[prepress]
bleed = "3mm"
marks = "crop cross"
marks_style = "japanese"
"#;
        let (stripped, prepress) = parse_and_strip_toml_prepress(toml);
        let project = ProjectConfig::from_toml(&stripped).expect("parse project");
        let pub_cfg = project.publication.unwrap();
        let manifest = WebPubManifest {
            name: pub_cfg.title,
            in_language: Some("ja".to_owned()),
            reading_progression: Some("ltr".to_owned()),
            reading_order: vec![WebPubLink {
                url: "ch1.html".to_owned(),
                name: Some("Ch 1".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            }],
            resources: Vec::new(),
            prepress,
        };
        let mut fonts = FontBundle::new();
        let bytes = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").unwrap();
        fonts
            .add_font(sorane_typeset::font::FontRole::Regular, bytes, 0)
            .unwrap();
        let chapters = vec![(
            "ch1.html".to_owned(),
            "<html><body><h1>Chapter 1</h1><p>Body text.</p></body></html>".to_owned(),
        )];
        let (tree, pdf_bytes) = render_webpub_chapters_to_pdf_with_prepress(
            &manifest,
            &chapters,
            &["@page { size: A5; margin: 15mm; }"],
            &fonts,
            &sorane_typeset::pdf::PdfOptions::default(),
            &PdfMetadata::default(),
            &sorane_typeset::pdf::PrepressOptions::default(),
        )
        .expect("render PDF with [prepress]");
        assert!(tree.pages[0].bleed_pt > 0.0);
        let pdf_str = String::from_utf8_lossy(&pdf_bytes);
        assert!(pdf_str.contains("/TrimBox"));
        assert!(pdf_str.contains("/BleedBox"));
    }
}
