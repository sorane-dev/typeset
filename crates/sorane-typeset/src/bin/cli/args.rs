// SPDX-License-Identifier: MIT OR Apache-2.0

//! CLI argument parsing, configuration defaults, bounded file readers, and input mode detection.

use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use sorane_mark::{WritingMode, typesetting::Profile};
use sorane_typeset::{
    epub::EpubWritingMode,
    font::FontRole,
    layout::{BindingSide, ImpositionMode, ImpositionOptions},
    pdf::{
        PdfAttachment, PdfAttachmentRelationship, PdfMetadata, PdfOptions, PdfStandard,
        PrepressOptions, RenderingIntent, SeparationPlate,
    },
    style::MarkStyle,
};

use super::fonts::{parse_font_collection_arg, parse_named_font_arg};

pub(crate) const USAGE: &str = "\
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
pub(crate) enum InputMode {
    Markdown,
    Legislation,
    Html,
    WebPub,
    ProjectConfig,
    Catalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputFormat {
    Pdf,
    Epub,
}

#[derive(Debug, Clone)]
pub(crate) struct FontArg {
    pub(crate) role: FontRole,
    pub(crate) spec: String,
}

#[derive(Debug, Clone)]
pub(crate) struct NamedFontArg {
    pub(crate) family: String,
    pub(crate) weight: u16,
    pub(crate) italic: bool,
    pub(crate) spec: String,
}

#[derive(Debug)]
pub(crate) struct CliConfig {
    pub(crate) input: String,
    pub(crate) mode: Option<InputMode>,
    pub(crate) output_format: Option<OutputFormat>,
    pub(crate) part: Option<String>,
    pub(crate) out: String,
    pub(crate) dump_ir: Option<PathBuf>,
    pub(crate) layout_report: Option<PathBuf>,
    pub(crate) strict_layout: bool,
    pub(crate) audit_glyphs: bool,
    pub(crate) fail_on_missing_glyphs: bool,
    pub(crate) fonts: Vec<FontArg>,
    pub(crate) named_fonts: Vec<NamedFontArg>,
    pub(crate) auto_fonts: bool,
    pub(crate) extra_css: Vec<PathBuf>,
    pub(crate) page_size: Option<String>,
    pub(crate) page_margin: Option<String>,
    pub(crate) writing_mode: Option<WritingMode>,
    pub(crate) epub_writing_mode: Option<EpubWritingMode>,
    pub(crate) profile: Option<Profile>,
    pub(crate) check: bool,
    pub(crate) spread: bool,
    pub(crate) title_page: bool,
    pub(crate) inline_footnotes: bool,
    pub(crate) sectionize: bool,
    pub(crate) target_counter_pages: bool,
    pub(crate) heading_numbers: bool,
    pub(crate) heading_number_depth: Option<u8>,
    pub(crate) heading_number_style: Option<String>,
    pub(crate) frontmatter_roman_pages: bool,
    pub(crate) highlight: bool,
    pub(crate) allow_safe_html: bool,
    pub(crate) no_print_styles: bool,
    pub(crate) pdf: PdfOptions,
    pub(crate) pdf_metadata: PdfMetadata,
    pub(crate) prepress: PrepressOptions,
    pub(crate) preflight: bool,
    pub(crate) preflight_json: Option<PathBuf>,
    pub(crate) preflight_html: Option<PathBuf>,
    pub(crate) book_plan: bool,
    pub(crate) book_plan_json: Option<PathBuf>,
    pub(crate) diff_against: Option<PathBuf>,
    pub(crate) diff_pdf: Option<PathBuf>,
    pub(crate) diff_json: Option<PathBuf>,
    pub(crate) diff_html: Option<PathBuf>,
    pub(crate) epub_cover: Option<PathBuf>,
    pub(crate) epub_publisher: Option<String>,
    pub(crate) epub_rights: Option<String>,
    pub(crate) epub_modified: Option<String>,
    pub(crate) epub_no_ncx: bool,
    pub(crate) epub_no_base_css: bool,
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

pub(crate) const MAX_CLI_TEXT_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_CLI_TOTAL_CHAPTER_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_CLI_FONT_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_CLI_PROJECT_ENTRIES: usize = 2048;
const MAX_CLI_ATTACHMENTS: usize = 64;
const MAX_CLI_TOTAL_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn read_bounded_bytes_cli(
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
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

pub(crate) fn read_bounded_string_cli(
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<String, String> {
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

pub(crate) fn detect_output_format(cfg: &CliConfig) -> OutputFormat {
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
    let epub_wm = EpubWritingMode::parse(raw)?;
    let mark_wm = match epub_wm {
        EpubWritingMode::VerticalRl | EpubWritingMode::VerticalLr => WritingMode::Vertical,
        EpubWritingMode::HorizontalLtr | EpubWritingMode::HorizontalRtl | EpubWritingMode::Auto => {
            WritingMode::Horizontal
        }
    };
    Ok((mark_wm, epub_wm))
}

pub(crate) fn parse_args<I>(iter: I) -> Result<Option<CliConfig>, String>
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
                cfg.pdf.standard = PdfStandard::parse(&val)?;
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
pub(crate) fn validate_revision_paths(cfg: &CliConfig, baseline: &Path) -> Result<(), String> {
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

pub(crate) fn detect_mode(input: &str, explicit: Option<InputMode>) -> InputMode {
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
