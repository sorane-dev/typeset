// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust PDF backend powered by `krilla` and `krilla-svg`.
//!
//! Supports commercial print boxes (`/MediaBox`, `/BleedBox`, `/TrimBox`), crop and registration
//! marks, `DeviceCMYK` and PDF `Separation` spot colors, clickable link annotations, and
//! `PDF/A-2b` / `PDF/UA-1` conformance validation.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    num::NonZeroU32,
    sync::Arc,
};

mod cmm;
mod color;
mod draw;
mod marks;
mod pdfx4;
mod preflight;
mod raw_pdf;
mod tagging;

use color::{
    ColorRenderContext, color_transform, is_white_paint, registration_krilla_color,
    resolve_cmyk_channels, resolve_effective_overprint, to_krilla_blend_mode, to_krilla_fill,
    to_krilla_stroke,
};
use draw::{
    PdfDrawCaches, build_krilla_glyphs, draw_item_onto_surface, emit_prepress_sentinel,
    item_draws_content, push_circle_path, push_rounded_rect_path,
};
use marks::{
    collect_document_spots, draw_layout_debug_overlay, draw_print_marks, draw_tac_heatmap_overlay,
};
use tagging::{TaggedList, TaggedTable, make_tag_group, run_lang_override};

pub use cmm::{IccCmykTransform, RenderingIntent, SeparationPlate};
pub use preflight::{
    PreflightFinding, PreflightReport, PreflightSeverity, audit_pdfx4_bytes, audit_pdfx6_bytes,
    preflight_fragment_tree, preflight_pdf, preflight_report_to_html,
};

use krilla::{
    Document, SerializeSettings,
    action::{Action, LinkAction},
    annotation::{Annotation, LinkAnnotation, Target},
    configure::{Accessibility, Archival, Configuration, ConfigurationBuilder, PdfVersion},
    destination::{Destination, XyzDestination},
    embed::{AssociationKind, EmbeddedFile, MimeType},
    geom::{PathBuilder, Point, Rect, Transform},
    graphic::Graphic,
    icc::ICCProfile,
    metadata::{DateTime, Metadata, PageLayout, TextDirection},
    outline::{Outline, OutlineNode},
    page::{NumberingStyle, PageLabel, PageSettings},
    paint::FillRule,
    tagging::{Artifact, ArtifactType, ContentTag, Tag, TagGroup, TagTree},
    text::Font,
};
#[cfg(feature = "svg")]
use krilla_svg::SvgSettings;

use crate::{
    TypesetError,
    font::FontBundle,
    layout::{
        DrawItem, FragmentTree, ImpositionMode, ImpositionOptions, OutlineEntry, PageFragment,
        PathCommand, SemanticTag, TableCellTag, impose_fragment_tree, vertical_advance,
    },
    style::{BlendMode, MarkStyle, OverprintMode, ProcessingStep},
};

/// Conversion factor from millimeters to PDF points (`72 / 25.4`).
pub(super) const MM_TO_PT: f32 = 72.0 / 25.4;
/// Margin reserved around the bleed box when Western crop/registration marks are enabled (`pt`).
const MARKS_PAD_PT: f32 = 18.0;
/// Japanese double tonbo stroke extension beyond the bleed box (`9.0 mm` in `pt`).
pub(super) const JP_TONBO_LEN_PT: f32 = 9.0 * MM_TO_PT;
/// Outer white safety margin beyond Japanese tonbo tips (`3.0 mm` in `pt`).
const JP_TONBO_OUTER_MARGIN_PT: f32 = 3.0 * MM_TO_PT;
/// Total margin reserved around the bleed box for Japanese double tonbo (`12.0 mm` in `pt`).
const JP_MARKS_PAD_PT: f32 = JP_TONBO_LEN_PT + JP_TONBO_OUTER_MARGIN_PT;
/// Stroke weight for Japanese tonbo (`0.3 pt`, ~0.106 mm).
pub(super) const JP_TONBO_STROKE_PT: f32 = 0.3;

/// PDF conformance standard enforced by `krilla` validators and prepress output intent export.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PdfStandard {
    /// Standard PDF 1.7 without strict archival/accessibility validation.
    #[default]
    Default,
    /// ISO 19005-2 PDF/A-2b archival conformance.
    PdfA2b,
    /// ISO 19005-3 PDF/A-3b archival conformance allowing embedded associated files (`/EmbeddedFiles`).
    PdfA3b,
    /// ISO 19005-4 PDF/A-4 archival conformance (PDF 2.0).
    PdfA4,
    /// ISO 15930-7 PDF/X-4 commercial prepress conformance with CMYK `GTS_PDFX` OutputIntent.
    PdfX4,
    /// ISO 15930-9 PDF/X-6 commercial prepress conformance (PDF 2.0 + CMYK `GTS_PDFX` OutputIntent).
    PdfX6,
    /// ISO 14289-1 PDF/UA-1 universal accessibility conformance.
    PdfUa1,
    /// Dual PDF/A-2b + PDF/UA-1 archival and accessible PDF conformance.
    PdfA2bUa1,
    /// Dual PDF/A-3b + PDF/UA-1 archival, accessible PDF conformance with embedded associated files.
    PdfA3bUa1,
}

impl PdfStandard {
    fn is_validated(self) -> bool {
        !matches!(self, Self::Default)
    }

    fn is_ua1(self) -> bool {
        matches!(self, Self::PdfUa1 | Self::PdfA2bUa1 | Self::PdfA3bUa1)
    }

    fn is_pdfx4(self) -> bool {
        matches!(self, Self::PdfX4 | Self::PdfX6)
    }

    fn is_pdfx6(self) -> bool {
        matches!(self, Self::PdfX6)
    }

    /// Parse a PDF conformance standard identifier (case-insensitive, e.g. `"pdf-a2b"`,
    /// `"pdf-x4"`, `"pdf-x6"`, `"pdf-ua1"`, `"pdf-a2b-ua1"`, `"pdf-a3b-ua1"`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "default" => Ok(Self::Default),
            "pdf-a2b" | "pdf/a-2b" | "pdfa2b" => Ok(Self::PdfA2b),
            "pdf-a3b" | "pdf/a-3b" | "pdfa3b" => Ok(Self::PdfA3b),
            "pdf-a4" | "pdf/a-4" | "pdfa4" => Ok(Self::PdfA4),
            "pdf-x4" | "pdf/x-4" | "pdfx4" => Ok(Self::PdfX4),
            "pdf-x6" | "pdf/x-6" | "pdfx6" => Ok(Self::PdfX6),
            "pdf-ua1" | "pdf/ua-1" | "pdfua1" => Ok(Self::PdfUa1),
            "pdf-a2b-ua1" | "pdf/a-2b+ua-1" | "pdfa2b-ua1" | "pdfa2bua1" => Ok(Self::PdfA2bUa1),
            "pdf-a3b-ua1" | "pdf/a-3b+ua-1" | "pdfa3b-ua1" | "pdfa3bua1" => Ok(Self::PdfA3bUa1),
            other => Err(format!(
                "unknown PDF standard {other:?}; expected default, pdf-a2b, pdf-a3b, pdf-a4, pdf-x4, pdf-x6, pdf-ua1, pdf-a2b-ua1, or pdf-a3b-ua1"
            )),
        }
    }
}

impl std::str::FromStr for PdfStandard {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// PDF/A-3 `/AFRelationship` describing how an embedded file relates to the enclosing document.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PdfAttachmentRelationship {
    /// The PDF was created from this source file (e.g. Markdown manuscript).
    Source,
    /// Machine-readable data used to derive or validate the document (e.g. JSON Schema, Spec IR).
    Data,
    /// An alternative representation of the document (e.g. XML / Factur-X).
    Alternative,
    /// Supplemental resources accompanying the document (e.g. SBOM, ABNF/CDDL grammars).
    #[default]
    Supplement,
    /// No specific relationship declared.
    Unspecified,
}

impl PdfAttachmentRelationship {
    fn to_krilla(self) -> AssociationKind {
        match self {
            Self::Source => AssociationKind::Source,
            Self::Data => AssociationKind::Data,
            Self::Alternative => AssociationKind::Alternative,
            Self::Supplement => AssociationKind::Supplement,
            Self::Unspecified => AssociationKind::Unspecified,
        }
    }
}

/// An embedded file attachment written to `/Names /EmbeddedFiles` (PDF/A-3 associated file).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PdfAttachment {
    /// Filename stored in `/UF` and `/F` (e.g. `"options.schema.json"`).
    pub name: String,
    /// IANA MIME media type (e.g. `"application/schema+json"`, `"application/json"`).
    pub mime_type: String,
    /// Human-readable description (`/Desc`, required for PDF/A-3 conformance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// PDF/A-3 `/AFRelationship` association kind.
    #[serde(default)]
    pub relationship: PdfAttachmentRelationship,
    /// Raw attachment payload bytes.
    #[serde(default, skip_serializing)]
    pub bytes: Vec<u8>,
}

impl PdfAttachment {
    /// Create a new PDF attachment with the given filename, MIME type, and raw payload bytes.
    pub fn new(
        name: impl Into<String>,
        mime_type: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            name: name.into(),
            mime_type: mime_type.into(),
            description: None,
            relationship: PdfAttachmentRelationship::Supplement,
            bytes: bytes.into(),
        }
    }

    /// Set the human-readable description (`/Desc`).
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        let s = description.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.description = Some(trimmed.to_owned());
        }
        self
    }

    /// Set the PDF/A-3 `/AFRelationship` association kind.
    pub fn with_relationship(mut self, relationship: PdfAttachmentRelationship) -> Self {
        self.relationship = relationship;
        self
    }
}

/// Options controlling PDF serialization.
#[derive(Debug, Clone)]
pub struct PdfOptions {
    /// Document title embedded in PDF metadata.
    pub title: Option<String>,
    /// RFC 3066 document language tag (e.g. `ja`, `en`).
    pub lang: Option<String>,
    /// Emit Tagged PDF structure tree (`/StructTreeRoot`).
    pub tagged: bool,
    /// Optional archival/accessibility/prepress conformance standard enforced during serialization.
    pub standard: PdfStandard,
    /// Emit clickable PDF link annotations for `DrawItem::TextRun` items with `href`.
    pub enable_links: bool,
    /// Optional 4-channel CMYK ICC profile bytes required for `PdfStandard::PdfX4` or CMYK PDF/A.
    pub cmyk_profile: Option<Vec<u8>>,
    /// Optional ICC OutputConditionIdentifier / name for PDF/X-4 `/OutputIntents` (e.g. `"Japan Color 2001 Coated"`).
    pub output_intent_name: Option<String>,
}

impl PdfOptions {
    /// Fill missing title and language from a prepared HTML document. Explicit
    /// values supplied by the caller always take precedence.
    #[must_use]
    pub fn with_document_defaults(mut self, doc: &crate::TypesetDocument) -> Self {
        if self.title.is_none() {
            self.title = doc.dom.title();
        }
        if self.lang.is_none() {
            self.lang.clone_from(&doc.lang);
        }
        self
    }
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            title: None,
            lang: None,
            tagged: true,
            standard: PdfStandard::Default,
            enable_links: true,
            cmyk_profile: None,
            output_intent_name: None,
        }
    }
}

/// Extended PDF document metadata embedded in `/Info` and XMP (`dc:creator`, `dc:description`,
/// `pdf:Keywords`, `xmp:CreatorTool`, document identifier, and PDF/A-3 embedded attachments)
/// without changing [`PdfOptions`]'s stable v1 struct layout.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PdfMetadata {
    /// Document authors (`/Author`, XMP `dc:creator`).
    #[serde(default)]
    pub authors: Vec<String>,
    /// Document subject or abstract description (`/Subject`, XMP `dc:description`).
    #[serde(default)]
    pub subject: Option<String>,
    /// Document keywords (`/Keywords`, XMP `pdf:Keywords`).
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Authoring application identifier (`/Creator`, XMP `xmp:CreatorTool`).
    #[serde(default)]
    pub creator: Option<String>,
    /// Optional stable document identifier embedded in XMP/trailer metadata.
    #[serde(default)]
    pub document_id: Option<String>,
    /// Optional embedded file attachments (`/Names /EmbeddedFiles`, supported in Default, PDF/UA-1, and PDF/A-3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<PdfAttachment>,
    /// Optional initial PDF viewer `/Catalog /PageLayout` (e.g. `TwoPageRight` for cover + spreads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_layout: Option<PdfPageLayout>,
}

/// Initial PDF viewer page display mode written to `/Catalog /PageLayout` (ISO 32000-1 §7.7.2).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PdfPageLayout {
    /// Display one page at a time (`/SinglePage`).
    SinglePage,
    /// Display pages in one continuous scrolling column (`/OneColumn`).
    OneColumn,
    /// Display pages in two continuous columns with odd pages on the left (`/TwoColumnLeft`).
    TwoColumnLeft,
    /// Display pages in two continuous columns with odd pages on the right (`/TwoColumnRight`).
    TwoColumnRight,
    /// Display two pages at a time (spread) with odd pages on the left (`/TwoPageLeft`).
    TwoPageLeft,
    /// Display two pages at a time (spread) with odd pages on the right — standard book cover layout (`/TwoPageRight`).
    TwoPageRight,
}

impl PdfPageLayout {
    /// Parse a CLI/JSON page layout name (case-insensitive, `-` / `_` interchangeable).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "single" | "single-page" | "singlepage" => Ok(Self::SinglePage),
            "one-column" | "onecolumn" | "continuous" => Ok(Self::OneColumn),
            "two-column-left" | "twocolumnleft" => Ok(Self::TwoColumnLeft),
            "two-column-right" | "twocolumnright" => Ok(Self::TwoColumnRight),
            "two-page-left" | "twopageleft" => Ok(Self::TwoPageLeft),
            "two-page-right" | "twopageright" | "spread" | "book" => Ok(Self::TwoPageRight),
            other => Err(format!(
                "unknown PDF page layout {other:?}; expected single-page, one-column, two-column-left, two-column-right, two-page-left, or two-page-right"
            )),
        }
    }

    fn to_krilla(self) -> PageLayout {
        match self {
            Self::SinglePage => PageLayout::SinglePage,
            Self::OneColumn => PageLayout::OneColumn,
            Self::TwoColumnLeft => PageLayout::TwoColumnLeft,
            Self::TwoColumnRight => PageLayout::TwoColumnRight,
            Self::TwoPageLeft => PageLayout::TwoPageLeft,
            Self::TwoPageRight => PageLayout::TwoPageRight,
        }
    }
}

impl PdfMetadata {
    /// Construct empty PDF metadata.
    pub fn new() -> Self {
        Self::default()
    }

    /// Extract fallback PDF metadata from standard HTML `<meta>` tags
    /// (`author`, `description`/`subject`, `keywords`, `generator`, `document-id`/`doc-id`).
    pub fn from_dom(dom: &crate::dom::Dom) -> Self {
        const MAX_META_ITEMS: usize = 64;
        const MAX_META_STRING_BYTES: usize = 4096;
        let clamp_str = |s: &str| -> String {
            if s.len() <= MAX_META_STRING_BYTES {
                s.to_owned()
            } else {
                let mut end = MAX_META_STRING_BYTES;
                while end > 0 && !s.is_char_boundary(end) {
                    end -= 1;
                }
                s[..end].to_owned()
            }
        };

        let mut authors = Vec::new();
        for raw in dom.meta_contents("author") {
            for part in raw.split([';', '\n']) {
                if authors.len() >= MAX_META_ITEMS {
                    break;
                }
                let t = part.trim();
                if !t.is_empty() && !authors.iter().any(|a| a == t) {
                    authors.push(clamp_str(t));
                }
            }
        }
        let subject = dom
            .meta_content("description")
            .or_else(|| dom.meta_content("subject"))
            .map(|s| clamp_str(&s));
        let mut keywords = Vec::new();
        for raw in dom.meta_contents("keywords") {
            for part in raw.split([',', ';', '\n']) {
                if keywords.len() >= MAX_META_ITEMS {
                    break;
                }
                let t = part.trim();
                if !t.is_empty() && !keywords.iter().any(|k| k == t) {
                    keywords.push(clamp_str(t));
                }
            }
        }
        let creator = dom.meta_content("generator").map(|s| clamp_str(&s));
        let document_id = dom
            .meta_content("document-id")
            .or_else(|| dom.meta_content("doc-id"))
            .or_else(|| dom.meta_content("dcterms.identifier"))
            .map(|s| clamp_str(&s));
        Self {
            authors,
            subject,
            keywords,
            creator,
            document_id,
            attachments: Vec::new(),
            page_layout: None,
        }
    }

    /// Fill any empty/`None` fields in `self` from `fallback`.
    pub fn with_fallback(mut self, fallback: &Self) -> Self {
        if self.authors.is_empty() {
            self.authors = fallback.authors.clone();
        }
        if self.subject.as_deref().is_none_or(|s| s.trim().is_empty()) {
            self.subject = fallback.subject.clone();
        }
        if self.keywords.is_empty() {
            self.keywords = fallback.keywords.clone();
        }
        if self.creator.as_deref().is_none_or(|s| s.trim().is_empty()) {
            self.creator = fallback.creator.clone();
        }
        if self
            .document_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            self.document_id = fallback.document_id.clone();
        }
        if self.attachments.is_empty() {
            self.attachments = fallback.attachments.clone();
        }
        if self.page_layout.is_none() {
            self.page_layout = fallback.page_layout;
        }
        self
    }

    /// Append an author name.
    pub fn with_author(mut self, author: impl Into<String>) -> Self {
        let s = author.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.authors.push(trimmed.to_owned());
        }
        self
    }

    /// Set the document subject / description.
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        let s = subject.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.subject = Some(trimmed.to_owned());
        }
        self
    }

    /// Replace or append keywords.
    pub fn with_keywords(mut self, keywords: impl IntoIterator<Item = String>) -> Self {
        for kw in keywords {
            let trimmed = kw.trim();
            if !trimmed.is_empty() {
                self.keywords.push(trimmed.to_owned());
            }
        }
        self
    }

    /// Set the authoring creator tool name.
    pub fn with_creator(mut self, creator: impl Into<String>) -> Self {
        let s = creator.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.creator = Some(trimmed.to_owned());
        }
        self
    }

    /// Set an explicit document identifier.
    pub fn with_document_id(mut self, document_id: impl Into<String>) -> Self {
        let s = document_id.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.document_id = Some(trimmed.to_owned());
        }
        self
    }

    /// Append a PDF/A-3 embedded file attachment.
    pub fn with_attachment(mut self, attachment: PdfAttachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// Set the initial PDF viewer `/Catalog /PageLayout` mode (e.g. `TwoPageRight` for books).
    pub fn with_page_layout(mut self, layout: PdfPageLayout) -> Self {
        self.page_layout = Some(layout);
        self
    }
}

/// Commercial offset prepress options controlling print mark conventions, color bars,
/// page info slugs, pure-black K-plate normalization, and preflight thresholds without changing
/// [`PdfOptions`]'s stable v1 struct layout.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PrepressOptions {
    /// Optional override for print mark geometry (`Western` vs. `Japanese` double tonbo).
    /// When set on pages that have no CSS `@page { marks: ... }`, enables both crop and cross marks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks_style: Option<MarkStyle>,
    /// Emit CMYK (+ used spot ink) color bars in the mark margin outside `/BleedBox`.
    #[serde(default)]
    pub color_bars: bool,
    /// Emit a registration-color page info slug (title, page number, trim size in mm, OutputIntent).
    #[serde(default)]
    pub page_info: bool,
    /// In `PdfStandard::PdfX4`, automatically convert neutral sRGB gray/black (`r == g == b`)
    /// into single-plate K (`DeviceCMYK(0, 0, 0, 1 - g/255)`) to prevent 4-color rich-black text.
    /// Defaults to `true`.
    #[serde(default = "default_true")]
    pub convert_neutral_black_to_k: bool,
    /// In `PdfStandard::PdfX4`, automatically apply fill overprint (`/OP false /op true /OPM 1`)
    /// to pure K100% small text (`font_size_pt <= overprint_black_max_size_pt`) unless overridden
    /// with CSS `-sorane-overprint: none`. Defaults to `true`.
    #[serde(default = "default_true")]
    pub overprint_black_text: bool,
    /// Maximum font size in points (`pt`) eligible for automatic K100% text overprint (default `12.0`).
    #[serde(default = "default_overprint_black_max_size")]
    pub overprint_black_max_size_pt: f32,
    /// CMYK total ink coverage (TAC) warning threshold in percent (default `300`).
    #[serde(default = "default_tac_warning")]
    pub tac_warning_pct: u16,
    /// CMYK total ink coverage (TAC) error threshold in percent (default `320`).
    #[serde(default = "default_tac_error")]
    pub tac_error_pct: u16,
    /// Minimum recommended effective raster image DPI for warnings (default `300.0`).
    #[serde(default = "default_min_image_dpi")]
    pub min_image_dpi: f32,
    /// Minimum acceptable effective raster image DPI below which an error is raised (default `150.0`).
    #[serde(default = "default_error_image_dpi")]
    pub error_image_dpi: f32,
    /// Abort PDF export with [`TypesetError::PdfEncode`] if any preflight error is detected.
    #[serde(default)]
    pub strict_preflight: bool,
    /// Optional commercial sheetfed imposition (2-up reader's spreads or saddle-stitch booklets
    /// with Left/Right binding, creep compensation, and spine fold marks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imposition: Option<ImpositionOptions>,
    /// Render a non-destructive DTP visual debug overlay (margin/content frame, active baseline
    /// grid hairlines, and magenta overflow highlights) on every page for proofing.
    #[serde(default)]
    pub debug_overlay: bool,
    /// Automatically separate sRGB vector, gradient, and FlateDecode raster colors into native
    /// `DeviceCMYK` using the Pure Rust ICC Color Management Module (CMM).
    #[serde(default)]
    pub convert_rgb_to_cmyk: bool,
    /// ICC rendering intent used when `convert_rgb_to_cmyk` is enabled (`perceptual` default).
    #[serde(default)]
    pub rendering_intent: RenderingIntent,
    /// Enable Adobe Black Point Compensation during ICC RGB→CMYK conversion (defaults to `true`).
    #[serde(default = "default_true")]
    pub black_point_compensation: bool,
    /// Render a non-destructive Total Area Coverage (TAC) & overprint proof heatmap overlay
    /// (amber for `> tac_warning_pct`, red for `> tac_error_pct`, green dashed outline for overprint).
    #[serde(default)]
    pub tac_heatmap: bool,
    /// When set, render a single-plate monochrome separation proof for C, M, Y, or K.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub separation_plate: Option<SeparationPlate>,
}

fn default_true() -> bool {
    true
}
fn default_overprint_black_max_size() -> f32 {
    12.0
}
fn default_tac_warning() -> u16 {
    300
}
fn default_tac_error() -> u16 {
    320
}
fn default_min_image_dpi() -> f32 {
    300.0
}
fn default_error_image_dpi() -> f32 {
    150.0
}

impl Default for PrepressOptions {
    fn default() -> Self {
        Self {
            marks_style: None,
            color_bars: false,
            page_info: false,
            convert_neutral_black_to_k: true,
            overprint_black_text: true,
            overprint_black_max_size_pt: 12.0,
            tac_warning_pct: 300,
            tac_error_pct: 320,
            min_image_dpi: 300.0,
            error_image_dpi: 150.0,
            strict_preflight: false,
            imposition: None,
            debug_overlay: false,
            convert_rgb_to_cmyk: false,
            rendering_intent: RenderingIntent::Perceptual,
            black_point_compensation: true,
            tac_heatmap: false,
            separation_plate: None,
        }
    }
}

impl PrepressOptions {
    /// Construct default commercial prepress options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Override print mark convention (`MarkStyle::Western` or `MarkStyle::Japanese`).
    pub fn with_marks_style(mut self, style: MarkStyle) -> Self {
        self.marks_style = Some(style);
        self
    }

    /// Enable or disable CMYK + spot color bars in the mark margin.
    pub fn with_color_bars(mut self, enabled: bool) -> Self {
        self.color_bars = enabled;
        self
    }

    /// Enable or disable the page info slug in the mark margin.
    pub fn with_page_info(mut self, enabled: bool) -> Self {
        self.page_info = enabled;
        self
    }

    /// Enable or disable automatic neutral sRGB black/gray -> single-plate K normalization in PDF/X-4.
    pub fn with_convert_neutral_black_to_k(mut self, enabled: bool) -> Self {
        self.convert_neutral_black_to_k = enabled;
        self
    }

    /// Enable or disable automatic fill overprint for pure K100% small text in PDF/X-4.
    pub fn with_overprint_black_text(mut self, enabled: bool) -> Self {
        self.overprint_black_text = enabled;
        self
    }

    /// Set the maximum font size (`pt`) for automatic K100% small-text overprint.
    pub fn with_overprint_black_max_size_pt(mut self, max_size_pt: f32) -> Self {
        if max_size_pt.is_finite() && max_size_pt >= 0.0 {
            self.overprint_black_max_size_pt = max_size_pt;
        }
        self
    }

    /// Enable or disable strict preflight enforcement during PDF serialization.
    pub fn with_strict_preflight(mut self, enabled: bool) -> Self {
        self.strict_preflight = enabled;
        self
    }

    /// Configure commercial sheetfed imposition (`ImpositionMode::Spread` or `ImpositionMode::Booklet`).
    pub fn with_imposition(mut self, imposition: ImpositionOptions) -> Self {
        self.imposition = Some(imposition);
        self
    }

    /// Enable or disable the DTP visual layout debug overlay (margins, baseline grid, overflows).
    pub fn with_debug_overlay(mut self, enabled: bool) -> Self {
        self.debug_overlay = enabled;
        self
    }

    /// Enable or disable automatic ICC RGB→CMYK separation for vectors, gradients, and FlateDecode rasters.
    pub fn with_convert_rgb_to_cmyk(mut self, enabled: bool) -> Self {
        self.convert_rgb_to_cmyk = enabled;
        self
    }

    /// Set the ICC rendering intent used when separating RGB to CMYK.
    pub fn with_rendering_intent(mut self, intent: RenderingIntent) -> Self {
        self.rendering_intent = intent;
        self
    }

    /// Enable or disable Adobe Black Point Compensation during ICC RGB→CMYK conversion.
    pub fn with_black_point_compensation(mut self, enabled: bool) -> Self {
        self.black_point_compensation = enabled;
        self
    }

    /// Enable or disable the Total Area Coverage (TAC) & overprint visual heatmap overlay.
    pub fn with_tac_heatmap(mut self, enabled: bool) -> Self {
        self.tac_heatmap = enabled;
        self
    }

    /// Restrict rendering to a single-plate monochrome separation proof (`C`, `M`, `Y`, or `K`).
    pub fn with_separation_plate(mut self, plate: Option<SeparationPlate>) -> Self {
        self.separation_plate = plate;
        self
    }
}

pub(super) fn effective_page_marks(
    page: &PageFragment,
    prepress: &PrepressOptions,
) -> (crate::style::PageMarks, MarkStyle) {
    let style = prepress.marks_style.unwrap_or(page.marks_style);
    let marks = if prepress.marks_style.is_some() && !page.marks.any() {
        crate::style::PageMarks {
            crop: true,
            cross: true,
        }
    } else {
        page.marks
    };
    (marks, style)
}

pub(super) fn page_trim_offset(page: &PageFragment, prepress: &PrepressOptions) -> f32 {
    let bleed = page.bleed_pt.max(0.0);
    let (marks, style) = effective_page_marks(page, prepress);
    let needs_slug = prepress.color_bars || prepress.page_info;
    let marks_pad = if marks.any() || needs_slug {
        match style {
            MarkStyle::Japanese => JP_MARKS_PAD_PT,
            MarkStyle::Western if needs_slug => JP_MARKS_PAD_PT,
            MarkStyle::Western => MARKS_PAD_PT,
        }
    } else {
        0.0
    };
    bleed + marks_pad
}

/// Map a [`PageFragment`]'s logical display page number and CSS `counter(page, <style>)` keyword
/// into a PDF `/PageLabels` entry (`ISO 32000-1 §12.4.2`).
fn page_label_for_fragment(page: &PageFragment) -> PageLabel {
    let style = match page.page_counter_style.as_deref() {
        Some("lower-roman") => NumberingStyle::LowerRoman,
        Some("upper-roman") => NumberingStyle::UpperRoman,
        Some("lower-alpha" | "lower-latin") => NumberingStyle::LowerAlpha,
        Some("upper-alpha" | "upper-latin") => NumberingStyle::UpperAlpha,
        _ => NumberingStyle::Arabic,
    };
    match u32::try_from(page.display_page_number)
        .ok()
        .and_then(NonZeroU32::new)
    {
        Some(offset) => PageLabel::new(Some(style), None, Some(offset)),
        None => PageLabel::new(None, Some(page.display_page_number.to_string()), None),
    }
}

/// Specification of a single spot color patch for commercial color bars.
fn build_configuration(standard: PdfStandard) -> Result<Configuration, TypesetError> {
    let builder = match standard {
        PdfStandard::Default => return Ok(Configuration::default()),
        PdfStandard::PdfA2b => ConfigurationBuilder::new().with_archival_validator(Archival::A2_B),
        PdfStandard::PdfA3b => ConfigurationBuilder::new().with_archival_validator(Archival::A3_B),
        PdfStandard::PdfA4 => ConfigurationBuilder::new().with_archival_validator(Archival::A4),
        PdfStandard::PdfX4 => ConfigurationBuilder::new().with_version(PdfVersion::Pdf16),
        PdfStandard::PdfX6 => ConfigurationBuilder::new().with_version(PdfVersion::Pdf20),
        PdfStandard::PdfUa1 => {
            ConfigurationBuilder::new().with_accessibility_validator(Accessibility::UA1)
        }
        PdfStandard::PdfA2bUa1 => ConfigurationBuilder::new()
            .with_archival_validator(Archival::A2_B)
            .with_accessibility_validator(Accessibility::UA1),
        PdfStandard::PdfA3bUa1 => ConfigurationBuilder::new()
            .with_archival_validator(Archival::A3_B)
            .with_accessibility_validator(Accessibility::UA1),
    };
    builder
        .finish()
        .map_err(|e| TypesetError::PdfEncode(format!("invalid PDF configuration: {e:?}")))
}

/// Maximum PDF page dimension in points (ISO 32000-1 default user-space ceiling = 200 in).
const MAX_PDF_PAGE_DIM_PT: f32 = 14_400.0;
/// Maximum PDF graphics-state clipping nesting depth.
const MAX_PDF_CLIP_DEPTH: usize = 64;
/// Maximum CMYK ICC profile size accepted for PDF/X-4 or CMYK PDF/A (16 MiB).
const MAX_ICC_PROFILE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of embedded PDF attachments per document.
const MAX_PDF_ATTACHMENTS: usize = 64;
/// Maximum size per embedded PDF attachment (16 MiB).
const MAX_PDF_ATTACHMENT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum cumulative bytes across all embedded PDF attachments (64 MiB).
const MAX_TOTAL_PDF_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

fn validate_cmyk_icc_profile(bytes: &[u8]) -> Result<(), TypesetError> {
    if bytes.len() < 128 || bytes.len() > MAX_ICC_PROFILE_BYTES {
        return Err(TypesetError::PdfEncode(
            "invalid CMYK ICC profile length".to_owned(),
        ));
    }
    if &bytes[16..20] != b"CMYK" || &bytes[36..40] != b"acsp" {
        return Err(TypesetError::PdfEncode(
            "invalid CMYK ICC profile header signature".to_owned(),
        ));
    }
    let declared_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if declared_len != bytes.len() {
        return Err(TypesetError::PdfEncode(
            "CMYK ICC profile declared header size does not match byte length".to_owned(),
        ));
    }
    Ok(())
}

fn validate_attachment_filename(name: &str) -> Result<(), TypesetError> {
    if name.is_empty() || name.len() > 255 {
        return Err(TypesetError::PdfEncode(
            "embedded PDF attachment name must be 1..=255 bytes".to_owned(),
        ));
    }
    if name.starts_with('.') || name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(TypesetError::PdfEncode(format!(
            "disallowed path characters in PDF attachment name {name:?}"
        )));
    }
    for ch in name.chars() {
        let cp = ch as u32;
        if cp < 0x20
            || cp == 0x7F
            || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || (0x202A..=0x202E).contains(&cp)
            || (0x2066..=0x2069).contains(&cp)
        {
            return Err(TypesetError::PdfEncode(format!(
                "disallowed control or BiDi character in PDF attachment name {name:?}"
            )));
        }
    }
    Ok(())
}

/// Render a paginated [`FragmentTree`] into deterministic PDF bytes using `krilla` and `krilla-svg`.
pub fn render_pdf(
    tree: &FragmentTree,
    fonts: &FontBundle,
    options: &PdfOptions,
) -> Result<Vec<u8>, TypesetError> {
    render_pdf_with_prepress(
        tree,
        fonts,
        options,
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
}

/// Render a paginated [`FragmentTree`] into deterministic PDF bytes with explicit [`PdfMetadata`]
/// (`/Author`, `/Subject`, `/Keywords`, `/Creator`, and document identifier) embedded in `/Info`
/// and XMP metadata streams.
pub fn render_pdf_with_metadata(
    tree: &FragmentTree,
    fonts: &FontBundle,
    options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<Vec<u8>, TypesetError> {
    render_pdf_with_prepress(tree, fonts, options, metadata, &PrepressOptions::default())
}

/// Render a paginated [`FragmentTree`] into deterministic PDF bytes with explicit [`PdfMetadata`]
/// and commercial offset [`PrepressOptions`] (Japanese double tonbo, color bars, page info slug,
/// pure-black K normalization, and optional strict preflight enforcement).
fn configure_pdf_metadata(
    doc: &mut Document,
    options: &PdfOptions,
    metadata: &PdfMetadata,
    tree: &FragmentTree,
    prepress: &PrepressOptions,
) -> (Option<String>, Option<String>) {
    let is_validated = options.standard.is_validated();
    let is_ua1 = options.standard.is_ua1();
    let is_pdfx4 = options.standard.is_pdfx4();
    // Deterministic metadata (deliberately no wall-clock timestamps).
    let mut meta = Metadata::new().producer("sorane-typeset".to_owned());
    let effective_title = options
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| (is_ua1 || is_pdfx4).then(|| "Untitled Document".to_owned()));
    if let Some(ref title) = effective_title {
        meta = meta.title(title.clone());
    }
    let effective_lang = options
        .lang
        .clone()
        .filter(|l| !l.trim().is_empty())
        .or_else(|| is_ua1.then(|| "und".to_owned()));
    if let Some(ref lang) = effective_lang {
        meta = meta.language(lang.clone());
    }
    let authors: Vec<String> = metadata
        .authors
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .map(str::to_owned)
        .collect();
    if !authors.is_empty() {
        meta = meta.authors(authors);
    }
    if let Some(subject) = metadata
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta = meta.description(subject.to_owned());
    }
    let keywords: Vec<String> = metadata
        .keywords
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .collect();
    if !keywords.is_empty() {
        meta = meta.keywords(keywords);
    }
    if let Some(creator) = metadata
        .creator
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        meta = meta.creator(creator.to_owned());
    }
    if let Some(document_id) = metadata
        .document_id
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        meta = meta.document_id(document_id.to_owned());
    }
    let is_r2l = tree.reading_progression == crate::style::WritingMode::VerticalRl
        || prepress.imposition.as_ref().is_some_and(|imp| {
            imp.mode != ImpositionMode::None && imp.binding == crate::layout::BindingSide::Right
        });
    if is_r2l {
        meta = meta.text_direction(TextDirection::RightToLeft);
    }
    if let Some(layout) = metadata.page_layout {
        meta = meta.page_layout(layout.to_krilla());
    }
    if is_validated {
        // Fixed deterministic date (zero wall-clock dependency) required by PDF/A and PDF/X.
        meta = meta.creation_date(DateTime::new(2026).month(1).day(1));
    }
    doc.set_metadata(meta);

    (effective_title, effective_lang)
}

fn embed_pdf_attachments(doc: &mut Document, metadata: &PdfMetadata) -> Result<(), TypesetError> {
    let deterministic_mod_date = DateTime::new(2026).month(1).day(1);
    if metadata.attachments.len() > MAX_PDF_ATTACHMENTS {
        return Err(TypesetError::PdfEncode(format!(
            "embedded PDF attachments exceed limit of {MAX_PDF_ATTACHMENTS}"
        )));
    }
    let mut total_attachment_bytes = 0usize;
    for att in &metadata.attachments {
        let name = att.name.trim();
        validate_attachment_filename(name)?;
        if att.bytes.len() > MAX_PDF_ATTACHMENT_BYTES {
            return Err(TypesetError::PdfEncode(format!(
                "embedded PDF attachment {name:?} exceeds {MAX_PDF_ATTACHMENT_BYTES} byte limit"
            )));
        }
        total_attachment_bytes = total_attachment_bytes.saturating_add(att.bytes.len());
        if total_attachment_bytes > MAX_TOTAL_PDF_ATTACHMENT_BYTES {
            return Err(TypesetError::PdfEncode(format!(
                "cumulative PDF attachment size exceeds {MAX_TOTAL_PDF_ATTACHMENT_BYTES} byte limit"
            )));
        }
        let mime = MimeType::new(att.mime_type.trim()).ok_or_else(|| {
            TypesetError::PdfEncode(format!(
                "invalid MIME type {:?} for PDF attachment {name:?}",
                att.mime_type
            ))
        })?;
        let description = att
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Embedded specification artifact")
            .to_owned();
        let embedded = EmbeddedFile {
            path: name.to_owned(),
            mime_type: Some(mime),
            description: Some(description),
            association_kind: att.relationship.to_krilla(),
            data: att.bytes.clone().into(),
            modification_date: Some(deterministic_mod_date),
            compress: None,
            location: None,
        };
        if doc.embed_file(embedded).is_none() {
            return Err(TypesetError::PdfEncode(format!(
                "duplicate PDF attachment filename {name:?}"
            )));
        }
    }

    Ok(())
}

fn build_krilla_fonts(fonts: &FontBundle) -> Result<Vec<Font>, TypesetError> {
    let mut krilla_fonts: Vec<Font> = Vec::with_capacity(fonts.faces().len());
    let mut seen_fonts: HashMap<(usize, u32), Font> = HashMap::new();
    for f in fonts.faces() {
        let key = (Arc::as_ptr(&f.data) as usize, f.face_index);
        if let Some(existing) = seen_fonts.get(&key) {
            krilla_fonts.push(existing.clone());
            continue;
        }
        let Some(font) = Font::new(Arc::clone(&f.data).into(), f.face_index) else {
            return Err(TypesetError::FontLoad(
                "failed to register one or more font faces with krilla".to_owned(),
            ));
        };
        seen_fonts.insert(key, font.clone());
        krilla_fonts.push(font);
    }
    Ok(krilla_fonts)
}

/// Apply graphics-state scope items (`ClipPush`/`ClipPop`/`TransformPush`/`BlendModePush`/
/// `PrepressPush`) outside Tagged PDF marked-content sequences so `q`/`Q` never cross `BDC`/`EMC`.
/// Returns `true` when `item` was handled as a scope control item.
fn apply_gfx_state_item(
    surface: &mut krilla::surface::Surface<'_>,
    item: &DrawItem,
    gfx_stack: &mut Vec<(bool, bool)>,
    prepress_stack: &mut Vec<(OverprintMode, Option<ProcessingStep>)>,
) -> bool {
    match item {
        DrawItem::ClipPush { rect, radius_pt } => {
            let mut pushed = false;
            if gfx_stack.len() < MAX_PDF_CLIP_DEPTH
                && rect.x.is_finite()
                && rect.y.is_finite()
                && rect.w.is_finite()
                && rect.h.is_finite()
                && radius_pt.is_finite()
                && rect.w > 0.0
                && rect.h > 0.0
            {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    surface.push_clip_path(&path, &FillRule::NonZero);
                    pushed = true;
                }
            }
            gfx_stack.push((false, pushed));
            true
        }
        DrawItem::ClipPathPush { commands, even_odd } => {
            let mut pushed = false;
            if !commands.is_empty() {
                let mut pb = PathBuilder::new();
                let mut all_finite = true;
                for cmd in commands {
                    match cmd {
                        PathCommand::MoveTo { x, y } if x.is_finite() && y.is_finite() => {
                            pb.move_to(*x, *y);
                        }
                        PathCommand::LineTo { x, y } if x.is_finite() && y.is_finite() => {
                            pb.line_to(*x, *y);
                        }
                        PathCommand::CubicTo {
                            cx1,
                            cy1,
                            cx2,
                            cy2,
                            x,
                            y,
                        } if cx1.is_finite()
                            && cy1.is_finite()
                            && cx2.is_finite()
                            && cy2.is_finite()
                            && x.is_finite()
                            && y.is_finite() =>
                        {
                            pb.cubic_to(*cx1, *cy1, *cx2, *cy2, *x, *y);
                        }
                        PathCommand::Close => pb.close(),
                        _ => {
                            all_finite = false;
                            break;
                        }
                    }
                }
                if all_finite && let Some(path) = pb.finish() {
                    let rule = if *even_odd {
                        FillRule::EvenOdd
                    } else {
                        FillRule::NonZero
                    };
                    surface.push_clip_path(&path, &rule);
                    pushed = true;
                }
            }
            gfx_stack.push((false, pushed));
            true
        }
        DrawItem::ClipPop => {
            if let Some((_, pushed)) = gfx_stack.pop()
                && pushed
            {
                surface.pop();
            }
            true
        }
        DrawItem::TransformPush { matrix } => {
            let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
            let pushed = if matrix.iter().all(|v| v.is_finite()) && det.abs() >= 1e-6 {
                surface.push_transform(&Transform::from_row(
                    matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5],
                ));
                true
            } else {
                false
            };
            gfx_stack.push((true, pushed));
            true
        }
        DrawItem::TransformPop => {
            if let Some((_, pushed)) = gfx_stack.pop()
                && pushed
            {
                surface.pop();
            }
            true
        }
        DrawItem::BlendModePush { mode } => {
            let pushed = if *mode != BlendMode::Normal {
                surface.push_blend_mode(to_krilla_blend_mode(*mode));
                true
            } else {
                false
            };
            gfx_stack.push((false, pushed));
            true
        }
        DrawItem::BlendModePop => {
            if let Some((_, pushed)) = gfx_stack.pop()
                && pushed
            {
                surface.pop();
            }
            true
        }
        DrawItem::PrepressPush {
            overprint,
            processing_step,
        } => {
            prepress_stack.push((*overprint, processing_step.clone()));
            true
        }
        DrawItem::PrepressPop => {
            prepress_stack.pop();
            true
        }
        _ => false,
    }
}

fn collect_item_link_annotation(
    item: &DrawItem,
    tree: &FragmentTree,
    page_offsets: &[f32],
    offset: f32,
) -> Option<(Rect, Target, String)> {
    let DrawItem::TextRun {
        x,
        baseline_y,
        font_size_pt,
        text,
        advance_pt,
        rotation_deg,
        glyphs,
        href: Some(url),
        ..
    } = item
    else {
        return None;
    };
    let has_ctl = url.bytes().any(|b| b < 0x20 || b == 0x7f);
    let target = if has_ctl {
        None
    } else if let Some(frag) = url.strip_prefix('#') {
        tree.anchors.get(frag).map(|anchor| {
            let tgt_off = page_offsets.get(anchor.page_index).copied().unwrap_or(0.0);
            Target::Destination(Destination::Xyz(XyzDestination::new(
                anchor.page_index,
                Point::from_xy(0.0, anchor.y_pt + tgt_off),
            )))
        })
    } else {
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:")
        {
            Some(Target::Action(Action::Link(LinkAction::new(
                url.to_owned(),
            ))))
        } else {
            None
        }
    };
    if let Some(target) = target {
        let link_rect = if vertical_advance(*rotation_deg, glyphs) {
            Rect::from_xywh(
                offset + *x - *font_size_pt * 0.5,
                offset + *baseline_y,
                *font_size_pt * 1.15,
                advance_pt.max(*font_size_pt * 0.5),
            )
        } else {
            Rect::from_xywh(
                offset + *x,
                offset + *baseline_y - *font_size_pt * 0.85,
                advance_pt.max(*font_size_pt * 0.5),
                *font_size_pt * 1.15,
            )
        };
        if let Some(rect) = link_rect {
            let alt = if !text.trim().is_empty() {
                text.trim().to_owned()
            } else {
                url.to_owned()
            };
            return Some((rect, target, alt));
        }
    }
    None
}

struct DocTagState {
    doc_group: TagGroup,
    table_tags: Option<TaggedTable>,
    table_footer_rows: BTreeSet<(usize, usize)>,
    list_tags: Option<TaggedList>,
    /// PDF/UA nesting follows the last emitted heading, even across pages. Returning
    /// to H1 must reset the next permitted level, including for generated indexes.
    previous_heading_level: u8,
    active_heading: Option<(u8, u8)>,
}

impl DocTagState {
    fn new() -> Self {
        Self {
            doc_group: TagGroup::new(Tag::Part),
            table_tags: None,
            table_footer_rows: BTreeSet::new(),
            list_tags: None,
            previous_heading_level: 0,
            active_heading: None,
        }
    }

    fn record_item(
        &mut self,
        tagged: &crate::layout::TaggedDrawItem,
        ident: krilla::tagging::Identifier,
        effective_lang: Option<&str>,
        is_ua1: bool,
    ) {
        let lang_override = run_lang_override(&tagged.item, effective_lang);
        let table_item_id = match &tagged.tag {
            SemanticTag::StructuredTableCell(cell) => Some(cell.table),
            SemanticTag::TableCaption { table } => Some(*table),
            _ => None,
        };
        let is_list_tag = matches!(
            tagged.tag,
            SemanticTag::ListLabel | SemanticTag::ListBody | SemanticTag::ListItem
        );
        if let Some(table) = &self.table_tags
            && table_item_id.is_none_or(|tid| tid != table.id)
            && let Some(table) = self.table_tags.take()
        {
            self.doc_group.push(table.finish(&self.table_footer_rows));
        }
        if !is_list_tag && let Some(list) = self.list_tags.take() {
            self.doc_group.push(list.finish());
        }
        if let SemanticTag::StructuredTableCell(cell) = &tagged.tag {
            self.table_tags
                .get_or_insert_with(|| TaggedTable::new(cell.table))
                .push(cell, ident, lang_override);
        } else if let SemanticTag::TableCaption { table } = &tagged.tag {
            self.table_tags
                .get_or_insert_with(|| TaggedTable::new(*table))
                .push_caption(ident, lang_override);
        } else if is_list_tag {
            let list = self.list_tags.get_or_insert_with(TaggedList::new);
            match tagged.tag {
                SemanticTag::ListLabel => list.push_label(ident, lang_override),
                SemanticTag::ListBody => list.push_body(ident, lang_override),
                _ => list.push_legacy_item(ident, lang_override),
            }
        } else {
            let effective_tag = match (&tagged.tag, is_ua1) {
                (SemanticTag::Heading(level), true) => {
                    let raw = (*level).clamp(1, 6);
                    let clamped = match self.active_heading {
                        Some((prev_raw, prev_clamped)) if prev_raw == raw => prev_clamped,
                        _ => {
                            let allowed_max = self.previous_heading_level.saturating_add(1).min(6);
                            let c = raw.min(allowed_max);
                            self.previous_heading_level = c;
                            self.active_heading = Some((raw, c));
                            c
                        }
                    };
                    SemanticTag::Heading(clamped)
                }
                _ => {
                    self.active_heading = None;
                    tagged.tag.clone()
                }
            };
            let mut group = make_tag_group(&effective_tag, &tagged.item, is_ua1);
            if let Some(lang) = lang_override {
                group.tag.set_lang(Some(lang.to_owned()));
            }
            group.push(ident);
            self.doc_group.push(group);
        }
    }

    fn finish(mut self) -> TagTree {
        if let Some(table) = self.table_tags {
            self.doc_group.push(table.finish(&self.table_footer_rows));
        }
        if let Some(list) = self.list_tags {
            self.doc_group.push(list.finish());
        }
        let mut tag_tree = TagTree::new();
        tag_tree.push(self.doc_group);
        tag_tree
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_pdf_postprocess(
    bytes: Vec<u8>,
    options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    effective_title: Option<&str>,
    prepress_tags: &[pdfx4::PrepressFormTag],
    cmm_transform: Option<&IccCmykTransform>,
) -> Result<Vec<u8>, TypesetError> {
    let is_pdfx4 = options.standard.is_pdfx4();
    let is_pdfx6 = options.standard.is_pdfx6();
    let raster_cmm = if prepress.convert_rgb_to_cmyk {
        cmm_transform
    } else {
        None
    };

    if is_pdfx4 {
        let icc_bytes = options.cmyk_profile.as_deref().ok_or_else(|| {
            TypesetError::PdfEncode("PdfStandard::PdfX4 requires a CMYK ICC profile".to_owned())
        })?;
        let intent_name = options
            .output_intent_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Custom CMYK");
        let title = effective_title.unwrap_or("Untitled Document");
        let params = pdfx4::PdfX4Params {
            icc_bytes,
            intent_name,
            title,
            metadata,
            trapped: false,
            is_pdfx6,
        };
        let final_bytes = pdfx4::append_prepress_and_pdfx4(
            bytes,
            prepress_tags,
            Some(&params),
            raster_cmm,
            prepress.separation_plate,
        )?;
        if prepress.strict_preflight {
            let x4_findings = if is_pdfx6 {
                preflight::audit_pdfx6_bytes(&final_bytes)
            } else {
                preflight::audit_pdfx4_bytes(&final_bytes)
            };
            if !x4_findings.is_empty() {
                let summary: Vec<String> = x4_findings
                    .iter()
                    .map(|f| format!("[{}] {}", f.code, f.message))
                    .collect();
                let label = if is_pdfx6 { "PDF/X-6" } else { "PDF/X-4" };
                return Err(TypesetError::PdfEncode(format!(
                    "{label} structural audit failed: {}",
                    summary.join("; ")
                )));
            }
        }
        return Ok(final_bytes);
    }

    if !prepress_tags.is_empty() || raster_cmm.is_some() || prepress.separation_plate.is_some() {
        return pdfx4::append_prepress_and_pdfx4(
            bytes,
            prepress_tags,
            None,
            raster_cmm,
            prepress.separation_plate,
        );
    }

    Ok(bytes)
}

/// Render a laid-out [`FragmentTree`] into deterministic PDF bytes with explicit [`PdfMetadata`]
/// and commercial offset [`PrepressOptions`] (including print marks, overprint, ICC CMYK
/// separation, OCG processing steps, and 2-up imposition).
pub fn render_pdf_with_prepress(
    tree: &FragmentTree,
    fonts: &FontBundle,
    options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
) -> Result<Vec<u8>, TypesetError> {
    if fonts.is_empty() {
        return Err(TypesetError::NoFontsLoaded);
    }

    let imposed: Cow<'_, FragmentTree> = match prepress.imposition {
        Some(ref imp) if imp.mode != ImpositionMode::None => {
            Cow::Owned(impose_fragment_tree(tree, imp))
        }
        _ => Cow::Borrowed(tree),
    };
    let tree: &FragmentTree = imposed.as_ref();

    let is_validated = options.standard.is_validated();
    let is_ua1 = options.standard.is_ua1();
    let is_pdfx4 = options.standard.is_pdfx4();
    let is_pdfx6 = options.standard.is_pdfx6();
    if is_pdfx4 {
        let icc = options.cmyk_profile.as_deref().ok_or_else(|| {
            TypesetError::PdfEncode(
                "PdfStandard::PdfX4/PdfX6 requires a 4-channel CMYK 'prtr' ICC profile in PdfOptions::cmyk_profile"
                    .to_owned(),
            )
        })?;
        pdfx4::validate_cmyk_output_profile_for_pdfx(icc, is_pdfx6)?;
        if !metadata.attachments.is_empty() {
            return Err(TypesetError::PdfEncode(
                "PdfStandard::PdfX4/PdfX6 forbids embedded file attachments (ISO 15930-7 §6.15)"
                    .to_owned(),
            ));
        }
    }
    let cmm_transform = color_transform(options, prepress)?;
    let color_ctx = ColorRenderContext::new(options, prepress, cmm_transform.as_ref());
    if is_pdfx4 || prepress.strict_preflight {
        let pre = preflight::preflight_fragment_tree_raw(tree, options, prepress, color_ctx);
        if is_pdfx4
            && let Some(spot_err) = pre
                .findings
                .iter()
                .find(|f| f.code == "PF-06" && f.severity == PreflightSeverity::Error)
        {
            return Err(TypesetError::PdfEncode(spot_err.message.clone()));
        }
        if prepress.strict_preflight && !pre.passed {
            let summary: Vec<String> = pre
                .findings
                .iter()
                .filter(|f| f.severity == PreflightSeverity::Error)
                .map(|f| format!("[{}] {}", f.code, f.message))
                .collect();
            return Err(TypesetError::PdfEncode(format!(
                "prepress preflight failed with {} error(s): {}",
                pre.error_count,
                summary.join("; ")
            )));
        }
    }
    let effective_links = options.enable_links && !is_pdfx4;
    let effective_tagged = options.tagged || is_ua1;
    let configuration = build_configuration(options.standard)?;
    let cmyk_profile =
        match options.cmyk_profile {
            Some(ref bytes) => {
                validate_cmyk_icc_profile(bytes)?;
                Some(ICCProfile::<4>::new(bytes).ok_or_else(|| {
                    TypesetError::PdfEncode("invalid CMYK ICC profile".to_owned())
                })?)
            }
            None => None,
        };

    let settings = SerializeSettings {
        enable_tagging: effective_tagged,
        compress_content_streams: true,
        no_device_cs: is_pdfx4,
        xmp_metadata: is_validated,
        cmyk_profile,
        configuration,
        #[cfg(feature = "svg")]
        render_svg_glyph_fn: krilla_svg::render_svg_glyph,
        ..Default::default()
    };
    let mut doc = Document::new_with(settings);

    let (effective_title, effective_lang) =
        configure_pdf_metadata(&mut doc, options, metadata, tree, prepress);
    embed_pdf_attachments(&mut doc, metadata)?;
    let krilla_fonts = build_krilla_fonts(fonts)?;
    let mut draw_caches = PdfDrawCaches::new();
    #[cfg(not(feature = "svg"))]
    if tree.pages.iter().any(|p| {
        p.items
            .iter()
            .any(|ti| matches!(ti.item, DrawItem::Svg { .. }))
    }) {
        return Err(TypesetError::SvgDecode(
            "SVG embedding requires the `svg` feature".to_owned(),
        ));
    }
    #[cfg(feature = "svg")]
    let usvg_fontdb = fonts.build_usvg_fontdb();
    #[cfg(feature = "svg")]
    let svg_settings = SvgSettings {
        embed_text: true,
        filter_scale: 2.0,
    };

    let page_offsets: Vec<f32> = tree
        .pages
        .iter()
        .map(|p| page_trim_offset(p, prepress))
        .collect();
    let doc_spots = if prepress.color_bars {
        collect_document_spots(tree)
    } else {
        Vec::new()
    };
    let intent_label = options
        .output_intent_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if is_pdfx4 { "Custom CMYK" } else { "Default" });
    let total_pages = tree.pages.len();
    let mut tag_state = DocTagState::new();
    let mut prepress_tags: Vec<pdfx4::PrepressFormTag> = Vec::new();
    let mut prepress_tag_ids: BTreeMap<pdfx4::PrepressFormTag, u32> = BTreeMap::new();

    let has_custom_page_labels = tree.pages.iter().enumerate().any(|(idx, p)| {
        p.display_page_number != idx + 1
            || p.page_counter_style
                .as_deref()
                .is_some_and(|s| !s.eq_ignore_ascii_case("decimal"))
    });

    for (page_idx, page_frag) in tree.pages.iter().enumerate() {
        let trim_w = page_frag.size.width_pt;
        let trim_h = page_frag.size.height_pt;
        let bleed = if page_frag.bleed_pt.is_finite() {
            page_frag.bleed_pt.clamp(0.0, 288.0)
        } else {
            0.0
        };
        let (eff_marks, eff_mark_style) = effective_page_marks(page_frag, prepress);
        let has_marks = eff_marks.any() || prepress.color_bars || prepress.page_info;
        let offset = if page_offsets[page_idx].is_finite() {
            page_offsets[page_idx].clamp(0.0, 320.0)
        } else {
            0.0
        };
        let media_w = trim_w + 2.0 * offset;
        let media_h = trim_h + 2.0 * offset;
        if !trim_w.is_finite()
            || !trim_h.is_finite()
            || !media_w.is_finite()
            || !media_h.is_finite()
            || media_w <= 0.0
            || media_h <= 0.0
            || media_w > MAX_PDF_PAGE_DIM_PT
            || media_h > MAX_PDF_PAGE_DIM_PT
        {
            return Err(TypesetError::PdfEncode(format!(
                "invalid PDF page dimensions ({media_w}x{media_h} pt) on page {}",
                page_idx + 1
            )));
        }

        let Some(mut page_settings) = PageSettings::from_wh(media_w, media_h) else {
            return Err(TypesetError::PdfEncode(format!(
                "invalid PDF page dimensions ({media_w}x{media_h} pt) on page {}",
                page_idx + 1
            )));
        };
        if has_custom_page_labels {
            let label = page_label_for_fragment(page_frag);
            page_settings = page_settings.with_page_label(label);
        }
        if bleed > 0.0 || has_marks || is_pdfx4 {
            page_settings =
                page_settings.with_trim_box(Rect::from_xywh(offset, offset, trim_w, trim_h));
        }
        if bleed > 0.0 || has_marks {
            page_settings = page_settings.with_bleed_box(Rect::from_xywh(
                offset - bleed,
                offset - bleed,
                trim_w + 2.0 * bleed,
                trim_h + 2.0 * bleed,
            ));
        }

        let media_bbox = Rect::from_xywh(0.0, 0.0, media_w, media_h);
        let mut page = doc.start_page_with(page_settings);
        let mut surface = page.surface();
        let mut page_links: Vec<(Rect, Target, String)> = Vec::new();
        let mut gfx_stack: Vec<(bool, bool)> = Vec::new(); // (is_transform, pushed)
        let mut prepress_stack: Vec<(OverprintMode, Option<ProcessingStep>)> = Vec::new();

        if offset > 0.0 {
            surface.push_transform(&Transform::from_translate(offset, offset));
        }

        for tagged in &page_frag.items {
            // Handle graphics-state clipping, 2D transforms, and prepress scopes outside Tagged PDF
            // marked-content sequences so `q`/`Q` never cross `BDC`/`EMC` boundaries.
            if apply_gfx_state_item(
                &mut surface,
                &tagged.item,
                &mut gfx_stack,
                &mut prepress_stack,
            ) {
                continue;
            }

            if let SemanticTag::TableFooterBackground { table, row } = tagged.tag {
                tag_state.table_footer_rows.insert((table, row));
                if matches!(tagged.item, DrawItem::Rect { rect, .. } if rect.w <= 0.0 || rect.h <= 0.0)
                {
                    continue;
                }
            }
            let is_artifact = matches!(
                tagged.tag,
                SemanticTag::Artifact
                    | SemanticTag::TableFooterBackground { .. }
                    | SemanticTag::StructuredTableCell(TableCellTag { repeated: true, .. })
            );

            let ident = if effective_tagged {
                if is_artifact {
                    Some(surface.start_tagged(ContentTag::Artifact(Artifact {
                        kind: ArtifactType::Other,
                        bbox: media_bbox,
                    })))
                } else {
                    Some(surface.start_tagged(ContentTag::Other))
                }
            } else {
                None
            };

            let (active_overprint, active_step) = prepress_stack
                .last()
                .map(|(op, st)| (*op, st.as_ref()))
                .unwrap_or((OverprintMode::Auto, None));
            let eff_overprint = resolve_effective_overprint(
                &tagged.item,
                active_overprint,
                active_step,
                is_pdfx4,
                prepress,
            );
            let needs_form_wrapper = (eff_overprint != pdfx4::EffectiveOverprint::None
                || active_step.is_some())
                && item_draws_content(&tagged.item);

            if needs_form_wrapper {
                let form_tag = pdfx4::PrepressFormTag {
                    overprint: eff_overprint,
                    processing_step: active_step.cloned(),
                };
                let marker_id = if let Some(&existing) = prepress_tag_ids.get(&form_tag) {
                    existing
                } else {
                    let next_id = (prepress_tags.len() + 1) as u32;
                    prepress_tags.push(form_tag.clone());
                    prepress_tag_ids.insert(form_tag, next_id);
                    next_id
                };
                let mut sb = surface.stream_builder();
                {
                    let mut sub_surface = sb.surface();
                    emit_prepress_sentinel(&mut sub_surface, marker_id);
                    draw_item_onto_surface(
                        &mut sub_surface,
                        &tagged.item,
                        color_ctx,
                        fonts,
                        &krilla_fonts,
                        &mut draw_caches,
                        is_validated,
                        #[cfg(feature = "svg")]
                        &usvg_fontdb,
                        #[cfg(feature = "svg")]
                        svg_settings,
                    );
                    sub_surface.finish();
                }
                let stream = sb.finish();
                let graphic = Graphic::new(stream, false);
                surface.draw_graphic(graphic);
            } else {
                draw_item_onto_surface(
                    &mut surface,
                    &tagged.item,
                    color_ctx,
                    fonts,
                    &krilla_fonts,
                    &mut draw_caches,
                    is_validated,
                    #[cfg(feature = "svg")]
                    &usvg_fontdb,
                    #[cfg(feature = "svg")]
                    svg_settings,
                );
            }

            if effective_links
                && let Some(link) =
                    collect_item_link_annotation(&tagged.item, tree, &page_offsets, offset)
            {
                page_links.push(link);
            }

            if effective_tagged {
                surface.end_tagged();
                if !is_artifact && let Some(ident) = ident {
                    tag_state.record_item(tagged, ident, effective_lang.as_deref(), is_ua1);
                }
            }
        }

        while let Some((_, pushed)) = gfx_stack.pop() {
            if pushed {
                surface.pop();
            }
        }

        if prepress.debug_overlay {
            if effective_tagged {
                let _ = surface.start_tagged(ContentTag::Artifact(Artifact {
                    kind: ArtifactType::Other,
                    bbox: media_bbox,
                }));
            }
            draw_layout_debug_overlay(&mut surface, page_frag, trim_w, trim_h, color_ctx);
            if effective_tagged {
                surface.end_tagged();
            }
        }

        if prepress.tac_heatmap {
            if effective_tagged {
                let _ = surface.start_tagged(ContentTag::Artifact(Artifact {
                    kind: ArtifactType::Other,
                    bbox: media_bbox,
                }));
            }
            draw_tac_heatmap_overlay(
                &mut surface,
                page_frag,
                trim_w,
                color_ctx,
                prepress,
                fonts,
                &krilla_fonts,
                is_validated,
            );
            if effective_tagged {
                surface.end_tagged();
            }
        }

        if offset > 0.0 {
            surface.pop();
        }

        if has_marks {
            if effective_tagged {
                let _ = surface.start_tagged(ContentTag::Artifact(Artifact {
                    kind: ArtifactType::Other,
                    bbox: media_bbox,
                }));
            }
            let page_info_slug = prepress.page_info.then(|| {
                let title_str = effective_title.as_deref().unwrap_or("Document");
                let w_mm = trim_w / MM_TO_PT;
                let h_mm = trim_h / MM_TO_PT;
                let plate_tag = prepress
                    .separation_plate
                    .map(|p| format!("  [Plate: {}]", p.label()))
                    .unwrap_or_default();
                format!(
                    "{title_str}  p.{}/{total_pages}  {w_mm:.1}x{h_mm:.1}mm  [{intent_label}]{plate_tag}",
                    page_idx + 1
                )
            });
            draw_print_marks(
                &mut surface,
                eff_marks,
                eff_mark_style,
                &page_frag.fold_marks_x_pt,
                offset,
                bleed,
                trim_w,
                trim_h,
                media_w,
                media_h,
                color_ctx,
                prepress,
                &doc_spots,
                page_info_slug.as_deref(),
                fonts,
                &krilla_fonts,
                is_validated,
            );
            if effective_tagged {
                surface.end_tagged();
            }
        }

        surface.finish();

        for (rect, target, alt) in page_links {
            let annot = Annotation::new_link(LinkAnnotation::new(rect, target), Some(alt));
            if effective_tagged {
                let annot_id = page.add_tagged_annotation(annot);
                let mut link_group = TagGroup::new(Tag::Link);
                link_group.push(annot_id);
                tag_state.doc_group.push(link_group);
            } else {
                page.add_annotation(annot);
            }
        }

        page.finish();
    }

    if effective_tagged {
        doc.set_tag_tree(tag_state.finish());
    }

    if !tree.outlines.is_empty() {
        let outline = build_hierarchical_outline(&tree.outlines, &page_offsets, tree.pages.len());
        doc.set_outline(outline);
    } else if is_ua1 && !tree.pages.is_empty() {
        let mut outline = Outline::new();
        let label = effective_title
            .clone()
            .unwrap_or_else(|| "Document".to_owned());
        let off = page_offsets.first().copied().unwrap_or(0.0);
        let dest = XyzDestination::new(0, Point::from_xy(off, off));
        outline.push_child(OutlineNode::new(label, dest).with_open(true));
        doc.set_outline(outline);
    }

    let bytes = doc
        .finish()
        .map_err(|e| TypesetError::PdfEncode(format!("{e:?}")))?;

    finalize_pdf_postprocess(
        bytes,
        options,
        metadata,
        prepress,
        effective_title.as_deref(),
        &prepress_tags,
        cmm_transform.as_ref(),
    )
}

fn build_hierarchical_outline(
    entries: &[OutlineEntry],
    page_offsets: &[f32],
    page_count: usize,
) -> Outline {
    let mut outline = Outline::new();
    let mut stack: Vec<(u8, OutlineNode)> = Vec::new();

    for entry in entries {
        if entry.page_index >= page_count || !entry.y_pt.is_finite() {
            continue;
        }
        let off = page_offsets.get(entry.page_index).copied().unwrap_or(0.0);
        let y = entry.y_pt + off;
        if !off.is_finite() || !y.is_finite() {
            continue;
        }
        let dest = XyzDestination::new(entry.page_index, Point::from_xy(off, y));
        let is_open = entry.open.unwrap_or(entry.level <= 1);
        let node = OutlineNode::new(entry.title.clone(), dest).with_open(is_open);
        while let Some(&(top_level, _)) = stack.last() {
            if top_level >= entry.level
                && let Some((_, finished)) = stack.pop()
            {
                if let Some((_, parent)) = stack.last_mut() {
                    parent.push_child(finished);
                } else {
                    outline.push_child(finished);
                }
            } else {
                break;
            }
        }
        stack.push((entry.level, node));
    }

    while let Some((_, finished)) = stack.pop() {
        if let Some((_, parent)) = stack.last_mut() {
            parent.push_child(finished);
        } else {
            outline.push_child(finished);
        }
    }

    outline
}
