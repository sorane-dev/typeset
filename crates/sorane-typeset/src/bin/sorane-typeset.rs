// SPDX-License-Identifier: MIT OR Apache-2.0

//! Standalone Pure Rust CSS Paged Media CLI (`sorane-typeset`).
//!
//! Converts Markdown (`.md` / `.markdown`), HTML5 (`.html` / `.htm`), or W3C / Vivliostyle
//! Web Publications (`publication.json` / directory) directly into deterministic PDF bytes
//! without a browser engine.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod revision;

use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use sorane_mark::typesetting::{Profile, Settings};
use sorane_mark::{
    BASE_CSS, ChapterPublicationMeta, FootnoteMode, Heading, HeadingIds, ProjectConfig,
    PublicationTocChapter, RenderOptions, StandaloneOptions, TOC_ENTRY_PLACEHOLDER, Theme,
    WritingMode, build_paged_media_css, build_shared_publication_css,
    extract_chapter_publication_meta, extract_toc_headings, find_auto_toc_insert_index,
    generate_publication_toc_html, should_include_chapter_in_toc,
};
use sorane_typeset::{
    catalog::{paginate_catalog, parse_catalog_json},
    diff::{build_revision_proof_tree, diff_fragment_trees},
    epub::{
        EpubAsset, EpubOptions, EpubWritingMode, render_html_to_epub,
        render_webpub_chapters_to_epub, render_webpub_manifest_file_to_epub_with_transform,
    },
    font::{FontBundle, FontRole},
    layout::{
        BindingSide, DrawItem, FragmentTree, ImpositionMode, ImpositionOptions, PageFragment,
        SemanticTag, TableCellTag, paginate_document,
    },
    pdf::{
        PdfAttachment, PdfAttachmentRelationship, PdfMetadata, PdfOptions, PreflightSeverity,
        PrepressOptions, RenderingIntent, SeparationPlate, preflight_fragment_tree, preflight_pdf,
        preflight_report_to_html, render_pdf_with_prepress,
    },
    prepare_document,
    style::MarkStyle,
    wasm::{parse_epub_writing_mode, parse_pdf_standard},
    webpub::{
        WebPubLink, WebPubManifest, inline_local_images_in_html, parse_webpub_manifest,
        render_webpub_chapters_to_pdf_with_prepress,
        render_webpub_manifest_file_with_transform_and_prepress, resolve_contained_file_under,
        resolve_css_imports_from_file,
    },
};

const USAGE: &str = "\
Usage: sorane-typeset [check] [OPTIONS] [INPUT]

INPUT may be a Markdown file (.md/.markdown), HTML file (.html/.htm),
a legislative manuscript (.law.json), a publication.json manifest,
a sorane-mark.toml project config, a WebPub/project directory,
or '-' for stdin (default: '-').

Mode & Output:
      --from markdown|html|webpub|project|legislation|catalog
                                    Override input format detection
      --format pdf|epub             Output format (auto-detects epub when -o ends with .epub)
      --part NAME                   Legislative paper: outline, bill, reason, comparison, references
      --webpub                      Alias for --from webpub
  -o, --out FILE                    Write PDF/EPUB to FILE (or '-' for stdout; default: '-')
      --profile NAME                Japanese typesetting profile (jp-general, jp-government,
                                    jp-diet-bill, jp-amendment, jp-gazette, jp-book, jp-report)
      check                         JSON report instead of PDF, fail on layout errors
      --strict-layout               Reject layout errors, unresolved links or nonconvergence
      --layout-report FILE          Write page and cross-reference diagnostics as JSON
      --audit-glyphs                Report missing (.notdef) glyphs across all pages to stderr
      --fail-on-missing-glyphs      Audit glyphs and exit non-zero if any .notdef glyph is found
      --dump-ir FILE                Write paginated FragmentTree JSON to FILE

Fonts (explicit by default for deterministic PDF output; not required for EPUB):
      --font-regular PATH[:INDEX|:*]
      --font-bold PATH[:INDEX|:*]
      --font-italic PATH[:INDEX|:*]
      --font-bold-italic PATH[:INDEX|:*]
      --font-mono PATH[:INDEX|:*]
      --font-cjk PATH[:INDEX|:*]
      --font-collection [ROLE:]PATH Load all faces from an OTC/TTC collection (default role: cjk)
      --font-family SPEC            Register named font family (repeatable):
                                    NAME[:bold|:italic|:bold-italic|:WEIGHT[:italic]]=PATH[:INDEX|:*]
      --auto-fonts                  Probe common Linux/macOS font paths at CLI boundary

Markdown / Standalone options:
      --page-size SIZE              CSS @page size (e.g. A4, A5, B5)
      --page-margin MARGIN          CSS @page margin (e.g. '18mm 16mm')
      --writing-mode horizontal|vertical|vertical-rl|vertical-lr
      --spread                      Enable left/right spread CSS
      --title-page                  Generate a title page from front matter / H1
      --inline-footnotes            Render paged footnotes inline
      --sectionize                  Wrap heading sections in <section>
      --target-counter-pages        Emit target-counter(..., pages) CSS rules
      --heading-numbers             Emit automatic CSS Counters heading numbering rules
      --heading-number-depth N      Max heading level (0..=6) to number
      --heading-number-style STYLE  auto, chapter-ja, chapter-ja-kanji, chapter-en, decimal, decimal-dot
      --frontmatter-roman-pages     Use lower-roman pages in front matter and reset to 1 at main matter
      --highlight                   Enable syntax highlighting in code blocks
      --allow-safe-html             Allow strict XSS-safe raw HTML & heading classes in Markdown
      --no-print-styles             Omit print stylesheets in standalone HTML

CSS, PDF & EPUB options:
      --extra-css FILE              Append extra stylesheet (repeatable)
      --title TEXT                  Document metadata title
      --lang LANG                   Document metadata BCP 47 / RFC 3066 language tag
      --author TEXT                 Document metadata author (repeatable)
      --subject TEXT                Document metadata subject / description
      --keywords LIST               Document metadata keywords (comma-separated, repeatable)
      --creator TEXT                PDF metadata creator tool name
      --document-id ID              Document unique identifier (PDF / EPUB dc:identifier)
      --attach PATH[:MIME[:DESC]]   Embed associated file in PDF/A-3 / PDF (repeatable, max 16 MiB)
      --no-tagged                   Disable Tagged PDF (/StructTreeRoot)
      --no-links                    Disable clickable PDF link annotations
      --pdf-standard default|pdf-a2b|pdf-a3b|pdf-a4|pdf-x4|pdf-x6|pdf-ua1|pdf-a2b-ua1|pdf-a3b-ua1
      --pdf-page-layout MODE        Initial PDF viewer layout (single-page, one-column, two-page-left, two-page-right, etc.)
      --cmyk-profile PATH           4-channel CMYK ICC profile (max 16 MiB; required for pdf-x4/pdf-x6)
      --output-intent-name NAME     ICC OutputConditionIdentifier for pdf-x4/pdf-x6 /OutputIntents
      --marks-style western|japanese
                                    Override print marks geometry (Japanese double tonbo vs. Western)
      --color-bars                  Draw CMYK + spot color bars in the mark margin
      --page-info                   Draw registration-color page info slug in the mark margin
      --preserve-rgb-black          Keep neutral sRGB black/gray as ICCBased sRGB in pdf-x4 (default converts to K-only)
      --convert-rgb-to-cmyk         Separate sRGB vectors, gradients, and FlateDecode rasters to DeviceCMYK via Pure Rust ICC CMM
      --rendering-intent INTENT     ICC intent for RGB->CMYK (perceptual, relative-colorimetric, saturation, absolute-colorimetric)
      --no-bpc                      Disable Adobe Black Point Compensation during ICC RGB->CMYK conversion
      --tac-heatmap                 Overlay Total Area Coverage (>300%/320%) & overprint heatmap proof
      --separation-plate PLATE      Render single-plate monochrome separation proof (cyan|magenta|yellow|black)
      --no-overprint-black          Disable automatic K100% small-text fill overprint in pdf-x4
      --overprint-black-max-pt PT   Maximum font size in pt for automatic K100% text overprint (default 12)
      --imposition none|spread|booklet
                                    Sheetfed 2-up press imposition (reader's spreads or saddle-stitch booklet)
      --binding left|right          Binding edge for imposition (left=LTR horizontal, right=Japanese vertical RTL)
      --creep-mm MM                 Total outer-to-inner booklet creep compensation in mm (default 0)
      --spine-width-mm MM           Optional spine/gutter width in mm between left & right halves (default 0)
      --signature-pages N           Pages per folded signature in booklet mode / book-plan (multiple of 4, e.g. 8, 16, 32)
      --collation-marks             Draw K100% spine collation step marks (背丁) on signature fronts
      --no-first-page-alone         Pair pages sequentially (1,2),(3,4) in spread mode (e.g. wrap-around covers)
      --preflight                   Print commercial offset preflight summary to stderr
      --preflight-json PATH         Write JSON prepress preflight report (ISO 15930-7/9 + GWG 2022)
      --preflight-report-html PATH  Write standalone HTML press-readiness preflight certificate
      --strict-preflight            Fail export if any prepress preflight error is detected
      --debug-layout                Overlay DTP proofing guides (margins, baseline grid, overflows)
      --book-plan                   Print commercial book structure / signature plan (台割) to stderr
      --book-plan-json PATH         Write book structure / signature plan JSON diagnostics
      --diff-against OLD_INPUT      Compare paginated editions, including WebPub and sorane-mark.toml
      --diff-pdf PATH               Write redline visual revision proof PDF (highlights + outer-margin change bars)
      --diff-json PATH              Write structured JSON revision diff report
      --diff-html PATH              Write an offline review with cross-page text and all page changes
      --cover PATH                  EPUB cover image file (PNG, JPEG, WebP, SVG; max 16 MiB)
      --publisher TEXT              EPUB dc:publisher metadata
      --rights TEXT                 EPUB dc:rights copyright/license statement
      --epub-modified TIMESTAMP     EPUB dcterms:modified UTC timestamp (YYYY-MM-DDThh:mm:ssZ)
      --no-ncx                      Omit EPUB 2 compatibility toc.ncx
      --no-epub-base-css            Omit built-in EPUB base stylesheet
  -h, --help                        Print this help message
  -V, --version                     Print version
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputMode {
    Markdown,
    Legislation,
    Html,
    WebPub,
    ProjectConfig,
    Catalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Pdf,
    Epub,
}

#[derive(Debug, Clone)]
struct FontArg {
    role: FontRole,
    spec: String,
}

#[derive(Debug, Clone)]
struct NamedFontArg {
    family: String,
    weight: u16,
    italic: bool,
    spec: String,
}

#[derive(Debug)]
struct CliConfig {
    input: String,
    mode: Option<InputMode>,
    output_format: Option<OutputFormat>,
    part: Option<String>,
    out: String,
    dump_ir: Option<PathBuf>,
    layout_report: Option<PathBuf>,
    strict_layout: bool,
    audit_glyphs: bool,
    fail_on_missing_glyphs: bool,
    fonts: Vec<FontArg>,
    named_fonts: Vec<NamedFontArg>,
    auto_fonts: bool,
    extra_css: Vec<PathBuf>,
    page_size: Option<String>,
    page_margin: Option<String>,
    writing_mode: Option<WritingMode>,
    epub_writing_mode: Option<EpubWritingMode>,
    profile: Option<Profile>,
    check: bool,
    spread: bool,
    title_page: bool,
    inline_footnotes: bool,
    sectionize: bool,
    target_counter_pages: bool,
    heading_numbers: bool,
    heading_number_depth: Option<u8>,
    heading_number_style: Option<String>,
    frontmatter_roman_pages: bool,
    highlight: bool,
    allow_safe_html: bool,
    no_print_styles: bool,
    pdf: PdfOptions,
    pdf_metadata: PdfMetadata,
    prepress: PrepressOptions,
    preflight: bool,
    preflight_json: Option<PathBuf>,
    preflight_html: Option<PathBuf>,
    book_plan: bool,
    book_plan_json: Option<PathBuf>,
    diff_against: Option<PathBuf>,
    diff_pdf: Option<PathBuf>,
    diff_json: Option<PathBuf>,
    diff_html: Option<PathBuf>,
    epub_cover: Option<PathBuf>,
    epub_publisher: Option<String>,
    epub_rights: Option<String>,
    epub_modified: Option<String>,
    epub_no_ncx: bool,
    epub_no_base_css: bool,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            input: "-".to_owned(),
            mode: None,
            output_format: None,
            part: None,
            out: "-".to_owned(),
            dump_ir: None,
            layout_report: None,
            strict_layout: false,
            audit_glyphs: false,
            fail_on_missing_glyphs: false,
            fonts: Vec::new(),
            named_fonts: Vec::new(),
            auto_fonts: false,
            extra_css: Vec::new(),
            page_size: None,
            page_margin: None,
            writing_mode: None,
            epub_writing_mode: None,
            profile: None,
            check: false,
            spread: false,
            title_page: false,
            inline_footnotes: false,
            sectionize: false,
            target_counter_pages: false,
            heading_numbers: false,
            heading_number_depth: None,
            heading_number_style: None,
            frontmatter_roman_pages: false,
            highlight: false,
            allow_safe_html: false,
            no_print_styles: false,
            pdf: PdfOptions::default(),
            pdf_metadata: PdfMetadata::default(),
            prepress: PrepressOptions::default(),
            preflight: false,
            preflight_json: None,
            preflight_html: None,
            book_plan: false,
            book_plan_json: None,
            diff_against: None,
            diff_pdf: None,
            diff_json: None,
            diff_html: None,
            epub_cover: None,
            epub_publisher: None,
            epub_rights: None,
            epub_modified: None,
            epub_no_ncx: false,
            epub_no_base_css: false,
        }
    }
}

fn next_value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String, String> {
    let raw = args
        .next()
        .ok_or_else(|| format!("{flag} requires a value"))?;
    raw.into_string()
        .map_err(|_| format!("{flag} value must be valid UTF-8"))
}

fn infer_attachment_mime(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".schema.json") {
        "application/schema+json"
    } else if lower.ends_with(".cdx.json") {
        "application/vnd.cyclonedx+json"
    } else if lower.ends_with(".spdx.json") {
        "application/spdx+json"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".xml") {
        "application/xml"
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        "application/yaml"
    } else if lower.ends_with(".abnf")
        || lower.ends_with(".cddl")
        || lower.ends_with(".ebnf")
        || lower.ends_with(".md")
        || lower.ends_with(".txt")
    {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

const MAX_CLI_TEXT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CLI_TOTAL_CHAPTER_BYTES: usize = 128 * 1024 * 1024;
const MAX_CLI_FONT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CLI_PROJECT_ENTRIES: usize = 2048;
const MAX_CLI_ATTACHMENTS: usize = 64;
const MAX_CLI_TOTAL_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

fn read_bounded_bytes_cli(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path)
        .map_err(|e| format!("failed to open {label} {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat {label} {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{label} {} is not a regular file", path.display()));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "{label} {} exceeds {max_bytes} byte limit ({} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read {label} {}: {e}", path.display()))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "{label} {} exceeds {max_bytes} byte limit",
            path.display()
        ));
    }
    Ok(buf)
}

fn read_bounded_string_cli(path: &Path, max_bytes: u64, label: &str) -> Result<String, String> {
    let bytes = read_bounded_bytes_cli(path, max_bytes, label)?;
    String::from_utf8(bytes)
        .map_err(|e| format!("{label} {} is not valid UTF-8: {e}", path.display()))
}

fn split_attach_spec(spec: &str) -> (&str, Option<&str>, Option<&str>) {
    // Handle Windows drive letter prefix like `C:\path\file.json:application/json:desc`.
    let bytes = spec.as_bytes();
    let search_from = if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes.get(2).is_some_and(|&b| b == b'\\' || b == b'/')
    {
        2
    } else {
        0
    };
    let Some(first_colon_rel) = spec[search_from..].find(':') else {
        return (spec.trim(), None, None);
    };
    let first_colon = search_from + first_colon_rel;
    let path = spec[..first_colon].trim();
    let rest = &spec[first_colon + 1..];
    match rest.split_once(':') {
        Some((mime, desc)) => (path, Some(mime.trim()), Some(desc.trim())),
        None => (path, Some(rest.trim()), None),
    }
}

fn parse_attach_arg(spec: &str) -> Result<PdfAttachment, String> {
    const MAX_ATTACHMENT_BYTES: u64 = 16 * 1024 * 1024;
    let (path_str, mime_opt, desc_opt) = split_attach_spec(spec);
    if path_str.is_empty() {
        return Err("--attach requires PATH[:MIME[:DESC]]".to_owned());
    }
    let path = Path::new(path_str);
    let buf = read_bounded_bytes_cli(path, MAX_ATTACHMENT_BYTES, "--attach")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("--attach path {path_str:?} has no valid UTF-8 filename"))?
        .to_owned();
    if name.len() > 255
        || name.starts_with('.')
        || name.contains("..")
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(format!("--attach filename {name:?} is disallowed"));
    }
    let mime = mime_opt
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| infer_attachment_mime(&name))
        .to_owned();
    let desc = desc_opt.filter(|s| !s.is_empty()).map(str::to_owned);
    let mut att = PdfAttachment::new(name, mime, buf)
        .with_relationship(PdfAttachmentRelationship::Supplement);
    if let Some(d) = desc {
        att = att.with_description(d);
    }
    Ok(att)
}

fn parse_mode(raw: &str) -> Result<InputMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "markdown" | "md" => Ok(InputMode::Markdown),
        "legislation" => Ok(InputMode::Legislation),
        "html" | "htm" => Ok(InputMode::Html),
        "webpub" | "publication" => Ok(InputMode::WebPub),
        "project" | "toml" => Ok(InputMode::ProjectConfig),
        "catalog" => Ok(InputMode::Catalog),
        other => Err(format!(
            "unknown --from mode {other:?}; expected markdown, html, legislation, webpub, project, or catalog"
        )),
    }
}

fn parse_output_format(raw: &str) -> Result<OutputFormat, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pdf" => Ok(OutputFormat::Pdf),
        "epub" | "epub3" => Ok(OutputFormat::Epub),
        other => Err(format!("unknown --format {other:?}; expected pdf or epub")),
    }
}

fn detect_output_format(cfg: &CliConfig) -> OutputFormat {
    if let Some(fmt) = cfg.output_format {
        return fmt;
    }
    if cfg.out != "-"
        && Path::new(&cfg.out)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
    {
        return OutputFormat::Epub;
    }
    OutputFormat::Pdf
}

fn parse_writing_mode(raw: &str) -> Result<(WritingMode, EpubWritingMode), String> {
    let epub_wm = parse_epub_writing_mode(raw)?;
    let mark_wm = match epub_wm {
        EpubWritingMode::VerticalRl | EpubWritingMode::VerticalLr => WritingMode::Vertical,
        EpubWritingMode::HorizontalLtr | EpubWritingMode::HorizontalRtl | EpubWritingMode::Auto => {
            WritingMode::Horizontal
        }
    };
    Ok((mark_wm, epub_wm))
}

fn parse_args<I>(iter: I) -> Result<Option<CliConfig>, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut cfg = CliConfig::default();
    let mut saw_input = false;
    let mut args = iter.into_iter().peekable();
    let mut positional_only = false;
    if args.peek().is_some_and(|v| v == "check") {
        args.next();
        cfg.check = true;
        cfg.strict_layout = true;
    }

    while let Some(raw) = args.next() {
        let s = raw
            .to_str()
            .ok_or_else(|| format!("argument is not valid UTF-8: {}", raw.to_string_lossy()))?;

        if positional_only || (!s.starts_with('-') || s == "-") {
            if saw_input {
                return Err(format!("unexpected extra positional argument: {s}"));
            }
            cfg.input = s.to_owned();
            saw_input = true;
            continue;
        }

        match s {
            "--" => positional_only = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("sorane-typeset {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--from" => {
                let val = next_value(&mut args, "--from")?;
                cfg.mode = Some(parse_mode(&val)?);
            }
            "--format" => {
                let val = next_value(&mut args, "--format")?;
                cfg.output_format = Some(parse_output_format(&val)?);
            }
            "--part" => cfg.part = Some(next_value(&mut args, s)?),
            "--webpub" => cfg.mode = Some(InputMode::WebPub),
            "-o" | "--out" => {
                cfg.out = next_value(&mut args, s)?;
            }
            "--profile" | "--typesetting-profile" => {
                cfg.profile = Some(next_value(&mut args, s)?.parse()?)
            }
            "--strict-layout" => cfg.strict_layout = true,
            "--audit-glyphs" => cfg.audit_glyphs = true,
            "--fail-on-missing-glyphs" => {
                cfg.audit_glyphs = true;
                cfg.fail_on_missing_glyphs = true;
            }
            "--layout-report" => {
                cfg.layout_report = Some(PathBuf::from(next_value(&mut args, s)?));
            }
            "--dump-ir" => {
                cfg.dump_ir = Some(PathBuf::from(next_value(&mut args, "--dump-ir")?));
            }
            "--font-regular" => cfg.fonts.push(FontArg {
                role: FontRole::Regular,
                spec: next_value(&mut args, s)?,
            }),
            "--font-bold" => cfg.fonts.push(FontArg {
                role: FontRole::Bold,
                spec: next_value(&mut args, s)?,
            }),
            "--font-italic" => cfg.fonts.push(FontArg {
                role: FontRole::Italic,
                spec: next_value(&mut args, s)?,
            }),
            "--font-bold-italic" => cfg.fonts.push(FontArg {
                role: FontRole::BoldItalic,
                spec: next_value(&mut args, s)?,
            }),
            "--font-mono" => cfg.fonts.push(FontArg {
                role: FontRole::Mono,
                spec: next_value(&mut args, s)?,
            }),
            "--font-cjk" => cfg.fonts.push(FontArg {
                role: FontRole::CjkFallback,
                spec: next_value(&mut args, s)?,
            }),
            "--font-collection" => {
                let raw = next_value(&mut args, "--font-collection")?;
                cfg.fonts.push(parse_font_collection_arg(&raw)?);
            }
            "--font-family" => {
                let raw = next_value(&mut args, "--font-family")?;
                cfg.named_fonts.push(parse_named_font_arg(&raw)?);
            }
            "--auto-fonts" => cfg.auto_fonts = true,
            "--extra-css" => {
                cfg.extra_css
                    .push(PathBuf::from(next_value(&mut args, "--extra-css")?));
            }
            "--page-size" => cfg.page_size = Some(next_value(&mut args, "--page-size")?),
            "--page-margin" => cfg.page_margin = Some(next_value(&mut args, "--page-margin")?),
            "--writing-mode" => {
                let val = next_value(&mut args, "--writing-mode")?;
                let (mark_wm, epub_wm) = parse_writing_mode(&val)?;
                cfg.writing_mode = Some(mark_wm);
                cfg.epub_writing_mode = Some(epub_wm);
            }
            "--spread" => cfg.spread = true,
            "--title-page" => cfg.title_page = true,
            "--inline-footnotes" => cfg.inline_footnotes = true,
            "--sectionize" => cfg.sectionize = true,
            "--target-counter-pages" => cfg.target_counter_pages = true,
            "--heading-numbers" => cfg.heading_numbers = true,
            "--heading-number-depth" => {
                let raw = next_value(&mut args, "--heading-number-depth")?;
                let d = raw.trim().parse::<u8>().map_err(|_| {
                    format!("invalid --heading-number-depth {raw:?}; expected 0..=6")
                })?;
                if d > 6 {
                    return Err(format!(
                        "invalid --heading-number-depth {d}; expected 0..=6"
                    ));
                }
                cfg.heading_number_depth = Some(d);
            }
            "--heading-number-style" => {
                cfg.heading_number_style = Some(next_value(&mut args, "--heading-number-style")?);
            }
            "--frontmatter-roman-pages" => cfg.frontmatter_roman_pages = true,
            "--highlight" => cfg.highlight = true,
            "--allow-safe-html" => cfg.allow_safe_html = true,
            "--no-print-styles" => cfg.no_print_styles = true,
            "--title" => cfg.pdf.title = Some(next_value(&mut args, "--title")?),
            "--lang" => cfg.pdf.lang = Some(next_value(&mut args, "--lang")?),
            "--no-tagged" => cfg.pdf.tagged = false,
            "--no-links" => cfg.pdf.enable_links = false,
            "--pdf-standard" => {
                let val = next_value(&mut args, "--pdf-standard")?;
                cfg.pdf.standard = parse_pdf_standard(&val)?;
            }
            "--cmyk-profile" => {
                const MAX_CMYK_PROFILE_BYTES: u64 = 16 * 1024 * 1024;
                let path_str = next_value(&mut args, "--cmyk-profile")?;
                let file = fs::File::open(&path_str)
                    .map_err(|e| format!("failed to open --cmyk-profile {path_str:?}: {e}"))?;
                let meta = file
                    .metadata()
                    .map_err(|e| format!("failed to stat --cmyk-profile {path_str:?}: {e}"))?;
                if !meta.is_file() {
                    return Err(format!("--cmyk-profile {path_str:?} is not a regular file"));
                }
                if meta.len() > MAX_CMYK_PROFILE_BYTES {
                    return Err(format!(
                        "--cmyk-profile {path_str:?} exceeds 16 MiB limit ({} bytes)",
                        meta.len()
                    ));
                }
                let mut buf = Vec::new();
                file.take(MAX_CMYK_PROFILE_BYTES + 1)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("failed to read --cmyk-profile {path_str:?}: {e}"))?;
                if buf.len() as u64 > MAX_CMYK_PROFILE_BYTES {
                    return Err(format!("--cmyk-profile {path_str:?} exceeds 16 MiB limit"));
                }
                cfg.pdf.cmyk_profile = Some(buf);
            }
            "--output-intent-name" => {
                let val = next_value(&mut args, "--output-intent-name")?;
                if val.trim().is_empty() {
                    return Err("--output-intent-name must not be empty".to_owned());
                }
                cfg.pdf.output_intent_name = Some(val);
            }
            "--pdf-page-layout" => {
                let val = next_value(&mut args, "--pdf-page-layout")?;
                cfg.pdf_metadata.page_layout = Some(
                    sorane_typeset::pdf::PdfPageLayout::parse(&val)
                        .map_err(|e| format!("invalid --pdf-page-layout: {e}"))?,
                );
            }
            "--marks-style" => {
                let val = next_value(&mut args, "--marks-style")?;
                cfg.prepress.marks_style = Some(match val.trim().to_ascii_lowercase().as_str() {
                    "western" | "standard" => MarkStyle::Western,
                    "japanese" | "japan" | "tonbo" => MarkStyle::Japanese,
                    other => {
                        return Err(format!(
                            "invalid --marks-style {other:?}: expected 'western' or 'japanese'"
                        ));
                    }
                });
            }
            "--color-bars" => cfg.prepress.color_bars = true,
            "--page-info" => cfg.prepress.page_info = true,
            "--debug-layout" => cfg.prepress.debug_overlay = true,
            "--preserve-rgb-black" => cfg.prepress.convert_neutral_black_to_k = false,
            "--convert-rgb-to-cmyk" => cfg.prepress.convert_rgb_to_cmyk = true,
            "--rendering-intent" => {
                let val = next_value(&mut args, "--rendering-intent")?;
                cfg.prepress.rendering_intent = match val.trim().to_ascii_lowercase().as_str() {
                    "perceptual" => RenderingIntent::Perceptual,
                    "relative-colorimetric" | "relative" | "rel" => {
                        RenderingIntent::RelativeColorimetric
                    }
                    "saturation" => RenderingIntent::Saturation,
                    "absolute-colorimetric" | "absolute" | "abs" => {
                        RenderingIntent::AbsoluteColorimetric
                    }
                    other => {
                        return Err(format!(
                            "invalid --rendering-intent {other:?}: expected perceptual, relative-colorimetric, saturation, or absolute-colorimetric"
                        ));
                    }
                };
            }
            "--no-bpc" => cfg.prepress.black_point_compensation = false,
            "--tac-heatmap" => cfg.prepress.tac_heatmap = true,
            "--separation-plate" => {
                let val = next_value(&mut args, "--separation-plate")?;
                cfg.prepress.separation_plate = Some(
                    match val.trim().to_ascii_lowercase().as_str() {
                        "cyan" | "c" => SeparationPlate::Cyan,
                        "magenta" | "m" => SeparationPlate::Magenta,
                        "yellow" | "y" => SeparationPlate::Yellow,
                        "black" | "k" => SeparationPlate::Black,
                        other => {
                            return Err(format!(
                                "invalid --separation-plate {other:?}: expected cyan, magenta, yellow, or black"
                            ));
                        }
                    },
                );
            }
            "--no-overprint-black" => cfg.prepress.overprint_black_text = false,
            "--overprint-black-max-pt" => {
                let raw = next_value(&mut args, "--overprint-black-max-pt")?;
                let val = raw.trim().parse::<f32>().map_err(|_| {
                    format!("invalid --overprint-black-max-pt value {raw:?}: expected non-negative number")
                })?;
                if !val.is_finite() || val < 0.0 {
                    return Err(format!(
                        "invalid --overprint-black-max-pt value {raw:?}: expected non-negative number"
                    ));
                }
                cfg.prepress.overprint_black_max_size_pt = val;
            }
            "--imposition" => {
                let val = next_value(&mut args, "--imposition")?;
                let mode = match val.trim().to_ascii_lowercase().as_str() {
                    "none" | "off" => ImpositionMode::None,
                    "spread" | "2up" | "2-up" => ImpositionMode::Spread,
                    "booklet" | "saddle" | "saddle-stitch" => ImpositionMode::Booklet,
                    other => {
                        return Err(format!(
                            "invalid --imposition {other:?}: expected 'none', 'spread', or 'booklet'"
                        ));
                    }
                };
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.mode = mode;
            }
            "--binding" => {
                let val = next_value(&mut args, "--binding")?;
                let side = match val.trim().to_ascii_lowercase().as_str() {
                    "left" | "ltr" => BindingSide::Left,
                    "right" | "rtl" => BindingSide::Right,
                    other => {
                        return Err(format!(
                            "invalid --binding {other:?}: expected 'left' or 'right'"
                        ));
                    }
                };
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.binding = side;
            }
            "--creep-mm" => {
                let raw = next_value(&mut args, "--creep-mm")?;
                let mm = raw.trim().parse::<f32>().map_err(|_| {
                    format!("invalid --creep-mm value {raw:?}: expected non-negative number")
                })?;
                if !mm.is_finite() || mm < 0.0 {
                    return Err(format!(
                        "invalid --creep-mm value {raw:?}: expected non-negative number"
                    ));
                }
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.creep_pt = mm * (72.0 / 25.4);
            }
            "--spine-width-mm" => {
                let raw = next_value(&mut args, "--spine-width-mm")?;
                let mm = raw.trim().parse::<f32>().map_err(|_| {
                    format!("invalid --spine-width-mm value {raw:?}: expected non-negative number")
                })?;
                if !mm.is_finite() || mm < 0.0 {
                    return Err(format!(
                        "invalid --spine-width-mm value {raw:?}: expected non-negative number"
                    ));
                }
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.spine_width_pt = mm * (72.0 / 25.4);
            }
            "--no-first-page-alone" => {
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.first_page_alone = false;
            }
            "--signature-pages" => {
                let raw = next_value(&mut args, "--signature-pages")?;
                let n: usize = raw.parse().map_err(|_| {
                    format!(
                        "invalid --signature-pages value {raw:?}: expected positive multiple of 4"
                    )
                })?;
                if n == 0 || !n.is_multiple_of(4) {
                    return Err(format!(
                        "invalid --signature-pages value {raw:?}: expected positive multiple of 4"
                    ));
                }
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.signature_pages = Some(n);
            }
            "--collation-marks" => {
                let imp = cfg
                    .prepress
                    .imposition
                    .get_or_insert_with(ImpositionOptions::default);
                imp.collation_marks = true;
            }
            "--preflight" => cfg.preflight = true,
            "--preflight-json" => {
                cfg.preflight_json =
                    Some(PathBuf::from(next_value(&mut args, "--preflight-json")?));
            }
            "--preflight-report-html" => {
                cfg.preflight_html = Some(PathBuf::from(next_value(
                    &mut args,
                    "--preflight-report-html",
                )?));
            }
            "--strict-preflight" => cfg.prepress.strict_preflight = true,
            "--book-plan" => cfg.book_plan = true,
            "--book-plan-json" => {
                cfg.book_plan_json =
                    Some(PathBuf::from(next_value(&mut args, "--book-plan-json")?));
            }
            "--diff-against" => {
                cfg.diff_against = Some(PathBuf::from(next_value(&mut args, "--diff-against")?));
            }
            "--diff-pdf" => {
                cfg.diff_pdf = Some(PathBuf::from(next_value(&mut args, "--diff-pdf")?));
            }
            "--diff-html" => {
                cfg.diff_html = Some(PathBuf::from(next_value(&mut args, "--diff-html")?));
            }
            "--diff-json" => {
                cfg.diff_json = Some(PathBuf::from(next_value(&mut args, "--diff-json")?));
            }
            "--author" => {
                let val = next_value(&mut args, "--author")?;
                cfg.pdf_metadata = cfg.pdf_metadata.with_author(val);
            }
            "--subject" => {
                let val = next_value(&mut args, "--subject")?;
                cfg.pdf_metadata = cfg.pdf_metadata.with_subject(val);
            }
            "--keywords" => {
                let val = next_value(&mut args, "--keywords")?;
                let parts: Vec<String> = val
                    .split([',', ';'])
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                cfg.pdf_metadata = cfg.pdf_metadata.with_keywords(parts);
            }
            "--creator" => {
                let val = next_value(&mut args, "--creator")?;
                cfg.pdf_metadata = cfg.pdf_metadata.with_creator(val);
            }
            "--document-id" => {
                let val = next_value(&mut args, "--document-id")?;
                cfg.pdf_metadata = cfg.pdf_metadata.with_document_id(val);
            }
            "--attach" => {
                if cfg.pdf_metadata.attachments.len() >= MAX_CLI_ATTACHMENTS {
                    return Err(format!("--attach exceeds {MAX_CLI_ATTACHMENTS} file limit"));
                }
                let spec = next_value(&mut args, "--attach")?;
                let attachment = parse_attach_arg(&spec)?;
                let cur_total: usize = cfg
                    .pdf_metadata
                    .attachments
                    .iter()
                    .map(|a| a.bytes.len())
                    .sum();
                if cur_total.saturating_add(attachment.bytes.len()) > MAX_CLI_TOTAL_ATTACHMENT_BYTES
                {
                    return Err(format!(
                        "--attach total payload exceeds {MAX_CLI_TOTAL_ATTACHMENT_BYTES} byte limit"
                    ));
                }
                cfg.pdf_metadata = cfg.pdf_metadata.with_attachment(attachment);
            }
            "--cover" => {
                cfg.epub_cover = Some(PathBuf::from(next_value(&mut args, "--cover")?));
            }
            "--publisher" => {
                cfg.epub_publisher = Some(next_value(&mut args, "--publisher")?);
            }
            "--rights" => {
                cfg.epub_rights = Some(next_value(&mut args, "--rights")?);
            }
            "--epub-modified" => {
                cfg.epub_modified = Some(next_value(&mut args, "--epub-modified")?);
            }
            "--no-ncx" => cfg.epub_no_ncx = true,
            "--no-epub-base-css" => cfg.epub_no_base_css = true,
            other => return Err(format!("unknown option: {other}\n\n{USAGE}")),
        }
    }

    if cfg.check && cfg.out != "-" {
        return Err("check does not write PDF; use --layout-report FILE".into());
    }
    if cfg.input != "-" && cfg.out != "-" && Path::new(&cfg.input) == Path::new(&cfg.out) {
        return Err("--out must not overwrite input file".into());
    }
    if let Some(ir) = &cfg.dump_ir
        && (ir == Path::new("-")
            || (cfg.input != "-" && ir == Path::new(&cfg.input))
            || (cfg.out != "-" && ir == Path::new(&cfg.out)))
    {
        return Err("--dump-ir requires its own output file".into());
    }
    if let Some(report) = &cfg.layout_report
        && (report == Path::new(&cfg.out)
            || Some(report) == cfg.dump_ir.as_ref()
            || report == Path::new(&cfg.input)
            || report == Path::new("-"))
    {
        return Err("--layout-report requires its own output file".into());
    }
    if cfg.diff_against.is_none()
        && (cfg.diff_pdf.is_some() || cfg.diff_json.is_some() || cfg.diff_html.is_some())
    {
        return Err(
            "--diff-pdf, --diff-json and --diff-html require --diff-against OLD_INPUT".into(),
        );
    }
    if let Some(baseline) = &cfg.diff_against {
        validate_revision_paths(&cfg, baseline)?;
    }
    Ok(Some(cfg))
}

// A proof may be written alongside the book. Protect both entry points
// (including the implicit manifest of a directory) and keep reports separate.
fn validate_revision_paths(cfg: &CliConfig, baseline: &Path) -> Result<(), String> {
    if detect_output_format(cfg) == OutputFormat::Epub {
        return Err("--diff-against requires paginated output or check mode".into());
    }
    fn key(path: &Path) -> PathBuf {
        if let Ok(resolved) = fs::canonicalize(path) {
            return resolved;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        match (fs::canonicalize(parent), path.file_name()) {
            (Ok(dir), Some(file)) => dir.join(file),
            _ => path.to_path_buf(),
        }
    }
    let mut paths = BTreeSet::new();
    for input in [Path::new(&cfg.input), baseline] {
        paths.insert(key(input));
        if input.is_dir() {
            paths.insert(key(&input.join("publication.json")));
            paths.insert(key(&input.join("sorane-mark.toml")));
        }
    }
    let outputs = [
        (cfg.out != "-").then(|| Path::new(&cfg.out)),
        cfg.dump_ir.as_deref(),
        cfg.layout_report.as_deref(),
        cfg.book_plan_json.as_deref(),
        cfg.preflight_json.as_deref(),
        cfg.preflight_html.as_deref(),
        cfg.diff_json.as_deref(),
        cfg.diff_html.as_deref(),
        cfg.diff_pdf.as_deref(),
    ];
    for path in outputs.into_iter().flatten() {
        if path == Path::new("-") || !paths.insert(key(path)) {
            return Err(format!(
                "each revision report requires its own output file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn parse_font_spec(spec: &str) -> Result<(PathBuf, Option<u32>), String> {
    if let Some((path, idx_str)) = spec.rsplit_once(':')
        && !path.is_empty()
        && !idx_str.is_empty()
    {
        if idx_str == "*" {
            return Ok((PathBuf::from(path), None));
        }
        if idx_str.chars().all(|c| c.is_ascii_digit()) {
            let idx = idx_str
                .parse::<u32>()
                .map_err(|e| format!("invalid font face index in {spec:?}: {e}"))?;
            return Ok((PathBuf::from(path), Some(idx)));
        }
    }
    Ok((PathBuf::from(spec), Some(0)))
}

fn parse_font_collection_arg(raw: &str) -> Result<FontArg, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--font-collection requires a path".to_owned());
    }
    let (role, path) = if let Some((prefix, rest)) = trimmed.split_once(':') {
        let parsed_role = match prefix.trim().to_ascii_lowercase().as_str() {
            "regular" | "normal" => Some(FontRole::Regular),
            "bold" => Some(FontRole::Bold),
            "italic" | "oblique" => Some(FontRole::Italic),
            "bold-italic" | "bold_italic" | "bolditalic" => Some(FontRole::BoldItalic),
            "mono" | "monospace" => Some(FontRole::Mono),
            "cjk" | "cjk-fallback" => Some(FontRole::CjkFallback),
            _ => None,
        };
        if let Some(r) = parsed_role {
            (r, rest.trim())
        } else {
            (FontRole::CjkFallback, trimmed)
        }
    } else {
        (FontRole::CjkFallback, trimmed)
    };
    if path.is_empty() {
        return Err(format!("missing font collection path in {raw:?}"));
    }
    Ok(FontArg {
        role,
        spec: format!("{path}:*"),
    })
}

fn load_auto_fonts(bundle: &mut FontBundle) {
    let candidates: &[(FontRole, &[(&str, u32)])] = &[
        (
            FontRole::Regular,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Helvetica.ttc", 0),
                (r"C:\Windows\Fonts\segoeui.ttf", 0),
                (r"C:\Windows\Fonts\arial.ttf", 0),
            ],
        ),
        (
            FontRole::Bold,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Helvetica.ttc", 1),
                (r"C:\Windows\Fonts\segoeuib.ttf", 0),
                (r"C:\Windows\Fonts\arialbd.ttf", 0),
            ],
        ),
        (
            FontRole::Italic,
            &[
                (
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
                    0,
                ),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Italic.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Supplemental/Arial Italic.ttf", 0),
                (r"C:\Windows\Fonts\segoeuii.ttf", 0),
                (r"C:\Windows\Fonts\ariali.ttf", 0),
            ],
        ),
        (
            FontRole::BoldItalic,
            &[
                (
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
                    0,
                ),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-BoldItalic.ttf",
                    0,
                ),
                (
                    "/System/Library/Fonts/Supplemental/Arial Bold Italic.ttf",
                    0,
                ),
                (r"C:\Windows\Fonts\segoeuiz.ttf", 0),
                (r"C:\Windows\Fonts\arialbi.ttf", 0),
            ],
        ),
        (
            FontRole::Mono,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Menlo.ttc", 0),
                (r"C:\Windows\Fonts\consola.ttf", 0),
            ],
        ),
        (
            FontRole::CjkFallback,
            &[
                ("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf", 0),
                ("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc", 0),
                ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
                ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
                ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
                (r"C:\Windows\Fonts\YuGothR.ttc", 0),
                (r"C:\Windows\Fonts\yugothic.ttf", 0),
                (r"C:\Windows\Fonts\meiryo.ttc", 0),
                (r"C:\Windows\Fonts\msgothic.ttc", 0),
            ],
        ),
    ];

    for (role, paths) in candidates {
        for (path, face_index) in *paths {
            let p = Path::new(path);
            if p.is_file()
                && let Ok(bytes) = read_bounded_bytes_cli(p, MAX_CLI_FONT_BYTES, "auto-font")
                && bundle.add_font(*role, bytes, *face_index).is_ok()
            {
                break;
            }
        }
    }
}

fn parse_named_font_arg(raw: &str) -> Result<NamedFontArg, String> {
    let Some((lhs, rhs)) = raw.split_once('=') else {
        return Err(format!(
            "invalid --font-family {raw:?}; expected NAME[:bold|:italic|:bold-italic|:WEIGHT[:italic]]=PATH[:INDEX]"
        ));
    };
    let spec = rhs.trim();
    if spec.is_empty() {
        return Err(format!("missing font path in --font-family {raw:?}"));
    }
    let mut parts = lhs.split(':');
    let family = parts.next().unwrap_or("").trim();
    if family.is_empty() {
        return Err(format!("missing font family name in --font-family {raw:?}"));
    }
    let mut weight = 400_u16;
    let mut italic = false;
    for mod_tok in parts {
        let m = mod_tok.trim().to_ascii_lowercase();
        match m.as_str() {
            "" | "regular" | "normal" => {}
            "bold" => weight = 700,
            "italic" | "oblique" => italic = true,
            "bold-italic" | "bold_italic" | "bolditalic" => {
                weight = 700;
                italic = true;
            }
            num if num.chars().all(|c| c.is_ascii_digit()) => {
                let w = num
                    .parse::<u16>()
                    .map_err(|e| format!("invalid font weight in --font-family {raw:?}: {e}"))?;
                weight = w.clamp(100, 900);
            }
            other => {
                return Err(format!(
                    "unknown font style modifier {other:?} in --font-family {raw:?}"
                ));
            }
        }
    }
    Ok(NamedFontArg {
        family: family.to_owned(),
        weight,
        italic,
        spec: spec.to_owned(),
    })
}

fn load_fonts(cfg: &CliConfig) -> Result<FontBundle, String> {
    let mut bundle = FontBundle::new();
    for entry in &cfg.fonts {
        let (path, face_index) = parse_font_spec(&entry.spec)?;
        let bytes = read_bounded_bytes_cli(&path, MAX_CLI_FONT_BYTES, "font")?;
        match face_index {
            Some(idx) => {
                bundle
                    .add_font(entry.role, bytes, idx)
                    .map_err(|e| format!("failed to load font {}:{idx}: {e}", path.display()))?;
            }
            None => {
                bundle.add_font_collection(entry.role, bytes).map_err(|e| {
                    format!("failed to load font collection {}: {e}", path.display())
                })?;
            }
        }
    }
    for entry in &cfg.named_fonts {
        let (path, face_index) = parse_font_spec(&entry.spec)?;
        let bytes = read_bounded_bytes_cli(&path, MAX_CLI_FONT_BYTES, "font")?;
        match face_index {
            Some(idx) => {
                bundle
                    .add_named_font(&entry.family, entry.weight, entry.italic, bytes, idx)
                    .map_err(|e| {
                        format!(
                            "failed to load named font {:?} from {}:{idx}: {e}",
                            entry.family,
                            path.display()
                        )
                    })?;
            }
            None => {
                bundle
                    .add_named_font_collection(&entry.family, entry.weight, entry.italic, bytes)
                    .map_err(|e| {
                        format!(
                            "failed to load named font collection {:?} from {}: {e}",
                            entry.family,
                            path.display()
                        )
                    })?;
            }
        }
    }
    if cfg.auto_fonts && bundle.is_empty() {
        load_auto_fonts(&mut bundle);
    }
    if bundle.is_empty() {
        return Err(
            "no fonts loaded; pass explicit --font-regular/--font-bold/--font-cjk/--font-family flags (or opt into --auto-fonts)"
                .to_owned(),
        );
    }
    Ok(bundle)
}

fn detect_mode(input: &str, explicit: Option<InputMode>) -> InputMode {
    if let Some(m) = explicit {
        if m == InputMode::WebPub && input != "-" {
            let path = Path::new(input);
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
            {
                return InputMode::ProjectConfig;
            }
            if path.is_dir()
                && !path.join("publication.json").is_file()
                && path.join("sorane-mark.toml").is_file()
            {
                return InputMode::ProjectConfig;
            }
        }
        return m;
    }
    if input == "-" {
        return InputMode::Markdown;
    }
    if input.ends_with(".law.json") {
        return InputMode::Legislation;
    }
    if input.ends_with(".catalog.json") {
        return InputMode::Catalog;
    }
    let path = Path::new(input);
    if path.is_dir() {
        if path.join("publication.json").is_file() {
            return InputMode::WebPub;
        }
        if path.join("sorane-mark.toml").is_file() {
            return InputMode::ProjectConfig;
        }
        return InputMode::WebPub;
    }
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("publication.json"))
    {
        return InputMode::WebPub;
    }
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("sorane-mark.toml"))
    {
        return InputMode::ProjectConfig;
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm" | "xhtml") => InputMode::Html,
        Some("json") => InputMode::WebPub,
        Some("toml") => InputMode::ProjectConfig,
        _ => InputMode::Markdown,
    }
}

fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

struct RenderedChapter {
    html: String,
    raw_body_html: String,
    title: Option<String>,
    theme_css: Option<String>,
    chapter_meta: ChapterPublicationMeta,
    headings: Vec<Heading>,
}

fn wrap_chapter_html(
    body: &str,
    title: Option<&str>,
    lang: Option<&str>,
    ch_meta: Option<&ChapterPublicationMeta>,
) -> String {
    let lang_attr = lang
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!(" lang=\"{}\"", escape_html_text(l.trim())))
        .unwrap_or_default();
    let title_tag = title
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("<title>{}</title>", escape_html_text(t.trim())))
        .unwrap_or_default();
    let mut meta_tags = String::new();
    if let Some(m) = ch_meta {
        if let Some(ref matter) = m.matter {
            meta_tags.push_str(&format!(
                "<meta name=\"sorane.matter\" content=\"{}\">",
                escape_html_text(matter)
            ));
        }
        if let Some(numbered) = m.numbered {
            meta_tags.push_str(&format!(
                "<meta name=\"sorane.numbered\" content=\"{numbered}\">"
            ));
        }
        if let Some(toc) = m.toc {
            meta_tags.push_str(&format!("<meta name=\"sorane.toc\" content=\"{toc}\">"));
        }
    }
    format!(
        "<!DOCTYPE html>\n<html{lang_attr}>\n<head><meta charset=\"utf-8\">{title_tag}{meta_tags}</head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

fn is_safe_css_dimension(val: &str) -> bool {
    let v = val.trim();
    if v.is_empty() || v.len() > 24 {
        return false;
    }
    if v.eq_ignore_ascii_case("auto") {
        return true;
    }
    let bytes = v.as_bytes();
    let mut i = 0;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit {
        return false;
    }
    let unit = &v[i..];
    matches!(
        unit,
        "%" | "px" | "mm" | "cm" | "in" | "pt" | "em" | "rem" | "vw" | "vh" | ""
    )
}

fn parse_image_attr_block(raw_inner: &str) -> Option<String> {
    let mut styles = Vec::new();
    for tok in raw_inner.split_whitespace() {
        let (k, v) = tok.split_once('=')?;
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if !matches!(
            key.as_str(),
            "width" | "height" | "max-width" | "max-height"
        ) || !is_safe_css_dimension(val)
        {
            return None;
        }
        let css_val = if val.chars().all(|c| c.is_ascii_digit() || c == '.') {
            format!("{val}px")
        } else {
            val.to_owned()
        };
        styles.push(format!("{key}: {css_val}"));
    }
    if styles.is_empty() {
        None
    } else {
        Some(styles.join("; "))
    }
}

fn inject_style_into_img_tag(img_tag: &str, extra_style: &str) -> String {
    let lower = img_tag.to_ascii_lowercase();
    if let Some(pos) = lower.find("style=\"") {
        let val_start = pos + 7;
        if let Some(rel_end) = img_tag[val_start..].find('"') {
            let val_end = val_start + rel_end;
            let existing = img_tag[val_start..val_end].trim().trim_end_matches(';');
            let merged = if existing.is_empty() {
                extra_style.to_owned()
            } else {
                format!("{existing}; {extra_style}")
            };
            return format!("{}{}{}", &img_tag[..val_start], merged, &img_tag[val_end..]);
        }
    }
    if let Some(prefix) = img_tag.strip_suffix("/>") {
        format!("{prefix} style=\"{extra_style}\" />")
    } else if let Some(prefix) = img_tag.strip_suffix('>') {
        format!("{prefix} style=\"{extra_style}\">")
    } else {
        img_tag.to_owned()
    }
}

fn extract_img_alt_attr(img_tag: &str) -> Option<&str> {
    let bytes = img_tag.as_bytes();
    let lower = img_tag.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("alt=") {
        let pos = search + rel;
        let prev_ok = pos == 0 || bytes[pos - 1].is_ascii_whitespace();
        if prev_ok {
            let after = pos + 4;
            if let Some(&q) = bytes.get(after)
                && (q == b'"' || q == b'\'')
                && let Some(end_rel) = img_tag[after + 1..].find(q as char)
            {
                return Some(&img_tag[after + 1..after + 1 + end_rel]);
            }
        }
        search = pos + 4;
    }
    None
}

fn find_html_tag_end_cli(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn escape_figcaption_alt(raw_alt: &str) -> String {
    let mut out = String::with_capacity(raw_alt.len());
    for ch in raw_alt.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Apply Pandoc/VFM `{width=...}` / `{height=...}` image attribute blocks and promote standalone
/// captioned `<p><img ... alt="..."></p>` paragraphs into `<figure><img><figcaption>...</figcaption></figure>`.
fn enhance_markdown_figures(html: &str) -> String {
    // Pass 1: apply trailing `{width=...}` / `{height=...}` blocks immediately after `<img ...>`.
    let mut pass1 = String::with_capacity(html.len());
    let mut cursor = 0;
    while cursor < html.len() {
        let rest = &html[cursor..];
        let next_comment = rest.find("<!--");
        let next_img = rest.find("<img ");
        match (next_comment, next_img) {
            (Some(c_rel), Some(i_rel)) if c_rel < i_rel => {
                let c_start = cursor + c_rel;
                let end = html[c_start + 4..]
                    .find("-->")
                    .map(|p| c_start + 4 + p + 3)
                    .unwrap_or(html.len());
                pass1.push_str(&html[cursor..end]);
                cursor = end;
            }
            (_, Some(rel)) => {
                let img_start = cursor + rel;
                pass1.push_str(&html[cursor..img_start]);
                let Some(gt_rel) = find_html_tag_end_cli(&html[img_start + 5..]) else {
                    pass1.push_str(&html[img_start..]);
                    break;
                };
                let img_end = img_start + 5 + gt_rel + 1;
                let img_tag = &html[img_start..img_end];
                let after = &html[img_end..];
                if let Some(rest_brace) = after.strip_prefix('{')
                    && let Some(close_rel) = rest_brace.find('}')
                    && let Some(style_str) = parse_image_attr_block(&rest_brace[..close_rel])
                {
                    pass1.push_str(&inject_style_into_img_tag(img_tag, &style_str));
                    cursor = img_end + 1 + close_rel + 1;
                } else {
                    pass1.push_str(img_tag);
                    cursor = img_end;
                }
            }
            _ => {
                pass1.push_str(rest);
                break;
            }
        }
    }

    // Pass 2: promote standalone `<p><img ... alt="NONEMPTY"></p>` into `<figure>...</figure>`.
    let mut out = String::with_capacity(pass1.len());
    let mut pos = 0;
    while let Some(rel) = pass1[pos..].find("<p>") {
        let p_start = pos + rel;
        out.push_str(&pass1[pos..p_start]);
        let inner_start = p_start + 3;
        let Some(end_rel) = pass1[inner_start..].find("</p>") else {
            out.push_str(&pass1[p_start..]);
            pos = pass1.len();
            break;
        };
        let inner_end = inner_start + end_rel;
        let inner = pass1[inner_start..inner_end].trim();
        let is_single_img = inner.starts_with("<img ")
            && inner.ends_with('>')
            && find_html_tag_end_cli(&inner[5..]).is_some_and(|gt| 5 + gt + 1 == inner.len());
        if is_single_img
            && let Some(alt) = extract_img_alt_attr(inner)
            && !alt.trim().is_empty()
        {
            out.push_str("<figure>");
            out.push_str(inner);
            out.push_str("<figcaption>");
            out.push_str(&escape_figcaption_alt(alt));
            out.push_str("</figcaption></figure>");
        } else {
            out.push_str(&pass1[p_start..inner_end + 4]);
        }
        pos = inner_end + 4;
    }
    out.push_str(&pass1[pos..]);
    out
}

fn render_markdown_chapter_html(
    source: &str,
    render_opts: &RenderOptions,
    theme: Option<&Theme>,
    fallback_lang: Option<&str>,
) -> Result<RenderedChapter, String> {
    let rendered = sorane_mark::Renderer::with_options(render_opts)
        .theme_opt(theme)
        .render(source)
        .map_err(|e| format!("failed to render Markdown chapter: {e}"))?;
    let meta_opts = rendered
        .document
        .metadata
        .as_ref()
        .map(StandaloneOptions::from_metadata);
    let chapter_meta = rendered
        .document
        .metadata
        .as_ref()
        .map(extract_chapter_publication_meta)
        .unwrap_or_default();
    let title = meta_opts
        .as_ref()
        .and_then(|m| m.title.clone())
        .or_else(|| rendered.document.headings.first().map(|h| h.text.clone()));
    let lang = meta_opts
        .as_ref()
        .and_then(|m| m.lang.as_deref())
        .or(fallback_lang);
    let raw_body_html = rendered.document.html;
    let body_html = enhance_markdown_figures(&raw_body_html);
    let html = wrap_chapter_html(&body_html, title.as_deref(), lang, Some(&chapter_meta));
    let theme_css = rendered.stylesheet.map(|s| s.css);
    Ok(RenderedChapter {
        html,
        raw_body_html,
        title,
        theme_css,
        chapter_meta,
        headings: rendered.document.headings,
    })
}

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

fn run_project_config_mode(
    input_path: &Path,
    cfg: &CliConfig,
    css_refs: &[&str],
    fonts: &FontBundle,
) -> Result<(FragmentTree, Vec<u8>), String> {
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
    let project = ProjectConfig::from_toml(&toml_text).map_err(|e| e.to_string())?;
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
    if pub_cfg.inline_footnotes || cfg.inline_footnotes {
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

    let mut standalone_opts = project.standalone.unwrap_or_default();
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
    let project = ProjectConfig::from_toml(&toml_text).map_err(|e| e.to_string())?;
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
    render_opts.footnotes = FootnoteMode::Endnotes;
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

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
