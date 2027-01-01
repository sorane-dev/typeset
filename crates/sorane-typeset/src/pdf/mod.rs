// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust PDF backend powered by `krilla` and `krilla-svg`.
//!
//! Supports commercial print boxes (`/MediaBox`, `/BleedBox`, `/TrimBox`), crop and registration
//! marks, `DeviceCMYK` and PDF `Separation` spot colors, clickable link annotations, and
//! `PDF/A-2b` / `PDF/UA-1` conformance validation.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    num::{NonZeroU16, NonZeroU32},
    sync::Arc,
};

mod cmm;
mod pdfx4;
mod preflight;

pub use cmm::{IccCmykTransform, RenderingIntent, SeparationPlate};
pub use preflight::{
    PreflightFinding, PreflightReport, PreflightSeverity, audit_pdfx4_bytes, audit_pdfx6_bytes,
    preflight_fragment_tree, preflight_pdf, preflight_report_to_html,
};

use krilla::{
    Document, SerializeSettings,
    action::{Action, LinkAction},
    annotation::{Annotation, LinkAnnotation, Target},
    blend::BlendMode as KrillaBlendMode,
    color::{
        Color, cmyk, rgb,
        separation::{self, SeparationColorant, SeparationSpace},
    },
    configure::{Accessibility, Archival, Configuration, ConfigurationBuilder, PdfVersion},
    destination::{Destination, XyzDestination},
    embed::{AssociationKind, EmbeddedFile, MimeType},
    geom::{PathBuilder, Point, Rect, Size, Transform},
    graphic::Graphic,
    icc::ICCProfile,
    image::Image,
    metadata::{DateTime, Metadata, PageLayout, TextDirection},
    num::NormalizedF32,
    outline::{Outline, OutlineNode},
    page::{NumberingStyle, PageLabel, PageSettings},
    paint::{
        Fill, FillRule, LineCap, LineJoin, LinearGradient, RadialGradient, SpreadMethod, Stop,
        Stroke, StrokeDash,
    },
    surface::Surface,
    tagging::{
        Artifact, ArtifactType, ContentTag, Identifier, ListNumbering, TableHeaderScope, Tag,
        TagGroup, TagTree,
    },
    text::{Font, GlyphId, KrillaGlyph, Tag as FontTag},
};
#[cfg(feature = "svg")]
use krilla_svg::{SurfaceExt as _, SvgSettings};

use crate::{
    TypesetError,
    font::{FontBundle, FontVariation, ShapedGlyph},
    inline::PaintColor,
    layout::{
        DrawItem, FragmentTree, HeaderScope, ImageFormat, ImpositionMode, ImpositionOptions,
        OutlineEntry, PageFragment, PathCommand, SemanticTag, TableCellTag, impose_fragment_tree,
        vertical_advance,
    },
    style::{BlendMode, MarkStyle, OverprintMode, ProcessingStep},
};

/// Conversion factor from millimeters to PDF points (`72 / 25.4`).
const MM_TO_PT: f32 = 72.0 / 25.4;
/// Margin reserved around the bleed box when Western crop/registration marks are enabled (`pt`).
const MARKS_PAD_PT: f32 = 18.0;
/// Japanese double tonbo stroke extension beyond the bleed box (`9.0 mm` in `pt`).
const JP_TONBO_LEN_PT: f32 = 9.0 * MM_TO_PT;
/// Outer white safety margin beyond Japanese tonbo tips (`3.0 mm` in `pt`).
const JP_TONBO_OUTER_MARGIN_PT: f32 = 3.0 * MM_TO_PT;
/// Total margin reserved around the bleed box for Japanese double tonbo (`12.0 mm` in `pt`).
const JP_MARKS_PAD_PT: f32 = JP_TONBO_LEN_PT + JP_TONBO_OUTER_MARGIN_PT;
/// Stroke weight for Japanese tonbo (`0.3 pt`, ~0.106 mm).
const JP_TONBO_STROKE_PT: f32 = 0.3;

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

/// Return `true` when `c` represents 0% ink white (`CMYK(0,0,0,0)`, `RGB(255,255,255)`, or 0% spot tint)
/// which must never be overprinted per GWG 2022 (`PF-08`). Note: opaque white spot ink plates
/// (e.g. `spot(White, ...)` with `tint > 0`) return `false` and may safely overprint.
pub(super) fn is_white_paint(c: &PaintColor) -> bool {
    match c {
        PaintColor::Cmyk { c, m, y, k, a } => *a > 0 && *c == 0 && *m == 0 && *y == 0 && *k == 0,
        PaintColor::Rgba(rgba) => rgba.a > 0 && rgba.r == 255 && rgba.g == 255 && rgba.b == 255,
        PaintColor::Spot { tint, .. } => *tint == 0,
    }
}

/// Return `true` when `c` renders as opaque pure K100% black (`C=0, M=0, Y=0, K=255`).
pub(super) fn is_pure_k100_black(
    c: &PaintColor,
    is_pdfx4: bool,
    convert_neutral_black_to_k: bool,
) -> bool {
    match c {
        PaintColor::Cmyk { c, m, y, k, a } => {
            *a == 255 && *c == 0 && *m == 0 && *y == 0 && *k == 255
        }
        PaintColor::Rgba(rgba) => {
            is_pdfx4
                && convert_neutral_black_to_k
                && rgba.a == 255
                && rgba.r == 0
                && rgba.g == 0
                && rgba.b == 0
        }
        PaintColor::Spot { .. } => false,
    }
}

/// Resolve the effective `/ExtGState` overprint operation for `item`, enforcing GWG 2022 `PF-08`
/// white overprint suppression and ISO 19593-1 processing-step overprint defaults.
fn resolve_effective_overprint(
    item: &DrawItem,
    mode: OverprintMode,
    step: Option<&ProcessingStep>,
    is_pdfx4: bool,
    prepress: &PrepressOptions,
) -> pdfx4::EffectiveOverprint {
    let (mut want_fill, mut want_stroke) = match mode {
        OverprintMode::None => (false, false),
        OverprintMode::Fill => (true, false),
        OverprintMode::Stroke => (false, true),
        OverprintMode::All => (true, true),
        OverprintMode::Auto => {
            if step.is_some_and(ProcessingStep::requires_overprint_spot) {
                (true, true)
            } else if is_pdfx4
                && prepress.overprint_black_text
                && let DrawItem::TextRun {
                    font_size_pt,
                    color,
                    ..
                } = item
                && *font_size_pt <= prepress.overprint_black_max_size_pt
                && is_pure_k100_black(color, is_pdfx4, prepress.convert_neutral_black_to_k)
            {
                (true, false)
            } else {
                (false, false)
            }
        }
    };

    match item {
        DrawItem::Rect { fill, stroke, .. }
        | DrawItem::RoundedRect { fill, stroke, .. }
        | DrawItem::Path { fill, stroke, .. } => {
            // Only emit fill/stroke overprint when the primitive actually has a non-white fill/stroke.
            // GWG 2022 PF-08: never emit overprint on white objects.
            if fill.as_ref().is_none_or(is_white_paint) {
                want_fill = false;
            }
            if stroke.as_ref().map(|(c, _)| c).is_none_or(is_white_paint) {
                want_stroke = false;
            }
        }
        DrawItem::Line { color, .. } => {
            want_fill = false;
            if is_white_paint(color) {
                want_stroke = false;
            }
        }
        DrawItem::TextRun { color, .. } => {
            want_stroke = false;
            if is_white_paint(color) {
                want_fill = false;
            }
        }
        _ => {}
    }

    match (want_fill, want_stroke) {
        (false, false) => pdfx4::EffectiveOverprint::None,
        (true, false) => pdfx4::EffectiveOverprint::Fill,
        (false, true) => pdfx4::EffectiveOverprint::Stroke,
        (true, true) => pdfx4::EffectiveOverprint::All,
    }
}

fn emit_prepress_sentinel(surface: &mut Surface<'_>, marker_id: u32) {
    let mut pb = PathBuilder::new();
    let x0 = pdfx4::PREPRESS_SENTINEL_X0;
    let y0 = pdfx4::PREPRESS_SENTINEL_Y0;
    let x1 = x0 + marker_id as f32;
    pb.move_to(x0, y0);
    pb.line_to(x1, y0);
    pb.line_to(x1, y0 + 1.0);
    pb.close();
    if let Some(path) = pb.finish() {
        surface.push_clip_path(&path, &FillRule::NonZero);
        surface.pop();
    }
}

fn item_draws_content(item: &DrawItem) -> bool {
    match item {
        DrawItem::Rect { rect, fill, stroke }
        | DrawItem::RoundedRect {
            rect, fill, stroke, ..
        } => rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()),
        DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            width_pt,
            ..
        } => {
            x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
                && width_pt.is_finite()
        }
        DrawItem::Path {
            commands,
            fill,
            stroke,
        } => !commands.is_empty() && (fill.is_some() || stroke.is_some()),
        DrawItem::TextRun {
            x,
            baseline_y,
            font_size_pt,
            rotation_deg,
            glyphs,
            ..
        } => {
            x.is_finite()
                && baseline_y.is_finite()
                && font_size_pt.is_finite()
                && *font_size_pt > 0.0
                && rotation_deg.is_finite()
                && !glyphs.is_empty()
        }
        DrawItem::Svg { rect, svg_bytes } => rect.w > 0.0 && rect.h > 0.0 && !svg_bytes.is_empty(),
        DrawItem::RasterImage { rect, data, .. } => {
            rect.w > 0.0 && rect.h > 0.0 && !data.is_empty()
        }
        DrawItem::LinearGradient { rect, stops, .. }
        | DrawItem::RadialGradient { rect, stops, .. } => {
            rect.w > 0.0 && rect.h > 0.0 && stops.len() >= 2
        }
        DrawItem::ClipPush { .. }
        | DrawItem::ClipPathPush { .. }
        | DrawItem::ClipPop
        | DrawItem::TransformPush { .. }
        | DrawItem::TransformPop
        | DrawItem::BlendModePush { .. }
        | DrawItem::BlendModePop
        | DrawItem::PrepressPush { .. }
        | DrawItem::PrepressPop => false,
    }
}

#[derive(Debug, Clone, Copy)]
struct ColorRenderContext<'a> {
    is_pdfx4: bool,
    cmyk_capable: bool,
    convert_neutral_black_to_k: bool,
    cmm: Option<&'a IccCmykTransform>,
    separation_plate: Option<SeparationPlate>,
}

fn color_transform(
    options: &PdfOptions,
    prepress: &PrepressOptions,
) -> Result<Option<IccCmykTransform>, TypesetError> {
    if !prepress.convert_rgb_to_cmyk && prepress.separation_plate.is_none() {
        return Ok(None);
    }
    let intent = prepress.rendering_intent;
    let bpc = prepress.black_point_compensation;
    let transform = match options.cmyk_profile.as_deref() {
        Some(icc) => IccCmykTransform::from_cmyk_icc(icc, intent, bpc)?,
        None => IccCmykTransform::analytic_fallback(intent, bpc),
    };
    Ok(Some(transform))
}

impl<'a> ColorRenderContext<'a> {
    fn new(
        options: &PdfOptions,
        prepress: &PrepressOptions,
        cmm: Option<&'a IccCmykTransform>,
    ) -> Self {
        Self {
            is_pdfx4: options.standard.is_pdfx4(),
            cmyk_capable: options.cmyk_profile.is_some() || !options.standard.is_validated(),
            convert_neutral_black_to_k: prepress.convert_neutral_black_to_k,
            cmm,
            separation_plate: prepress.separation_plate,
        }
    }

    /// Process inks for a solid RGB paint, or None if the paint stays RGB.
    fn process_inks(self, rgba: &crate::inline::ColorRgba) -> Option<[u8; 4]> {
        if !self.cmyk_capable {
            return None;
        }
        if (self.is_pdfx4 || self.cmm.is_some())
            && self.convert_neutral_black_to_k
            && rgba.r == rgba.g
            && rgba.g == rgba.b
        {
            return Some([0, 0, 0, 255 - rgba.r]);
        }
        self.cmm.map(|tf| tf.srgb_to_cmyk(rgba.r, rgba.g, rgba.b))
    }
}

fn effective_page_marks(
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

fn page_trim_offset(page: &PageFragment, prepress: &PrepressOptions) -> f32 {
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

/// Build PDF `Separation /All` registration color so printer marks appear on every separation plate.
fn registration_krilla_color(cmyk_capable: bool) -> Color {
    let fallback = if cmyk_capable {
        cmyk::Color::new(255, 255, 255, 255).into()
    } else {
        rgb::Color::new(0, 0, 0).into()
    };
    let space = SeparationSpace::new(SeparationColorant::AllColorants, fallback);
    separation::Color::new(255, space).into()
}

/// Resolve an effective 8-bit `[c, m, y, k]` separation for `c` under `ctx`.
fn resolve_cmyk_channels(c: &PaintColor, ctx: ColorRenderContext<'_>) -> [u8; 4] {
    match c {
        PaintColor::Cmyk { c, m, y, k, .. } => [*c, *m, *y, *k],
        PaintColor::Rgba(rgba) => {
            if ctx.convert_neutral_black_to_k && rgba.r == rgba.g && rgba.g == rgba.b {
                [0, 0, 0, 255_u8.saturating_sub(rgba.r)]
            } else if let Some(tf) = ctx.cmm {
                tf.srgb_to_cmyk(rgba.r, rgba.g, rgba.b)
            } else {
                let fallback =
                    IccCmykTransform::analytic_fallback(RenderingIntent::Perceptual, true);
                fallback.srgb_to_cmyk(rgba.r, rgba.g, rgba.b)
            }
        }
        PaintColor::Spot {
            tint,
            fallback,
            fallback_cmyk,
            ..
        } => {
            let scale = f32::from(*tint) / 255.0;
            if let Some([cc, mm, yy, kk]) = fallback_cmyk {
                [
                    (f32::from(*cc) * scale).round() as u8,
                    (f32::from(*mm) * scale).round() as u8,
                    (f32::from(*yy) * scale).round() as u8,
                    (f32::from(*kk) * scale).round() as u8,
                ]
            } else {
                let base = if let Some(tf) = ctx.cmm {
                    tf.srgb_to_cmyk(fallback.r, fallback.g, fallback.b)
                } else {
                    let fb = IccCmykTransform::analytic_fallback(RenderingIntent::Perceptual, true);
                    fb.srgb_to_cmyk(fallback.r, fallback.g, fallback.b)
                };
                [
                    (f32::from(base[0]) * scale).round() as u8,
                    (f32::from(base[1]) * scale).round() as u8,
                    (f32::from(base[2]) * scale).round() as u8,
                    (f32::from(base[3]) * scale).round() as u8,
                ]
            }
        }
    }
}

fn to_krilla_color(c: &PaintColor, ctx: ColorRenderContext<'_>) -> Color {
    if let Some(plate) = ctx.separation_plate {
        let cmyk = resolve_cmyk_channels(c, ctx);
        let ink = plate.extract(cmyk);
        return if ctx.cmyk_capable {
            cmyk::Color::new(0, 0, 0, ink).into()
        } else {
            let g = 255_u8.saturating_sub(ink);
            rgb::Color::new(g, g, g).into()
        };
    }
    match c {
        PaintColor::Rgba(rgba) => {
            if let Some([cc, mm, yy, kk]) = ctx.process_inks(rgba) {
                cmyk::Color::new(cc, mm, yy, kk).into()
            } else {
                rgb::Color::new(rgba.r, rgba.g, rgba.b).into()
            }
        }
        PaintColor::Cmyk { c, m, y, k, .. } => cmyk::Color::new(*c, *m, *y, *k).into(),
        PaintColor::Spot {
            name,
            tint,
            fallback,
            fallback_cmyk,
        } => {
            let alt = if ctx.cmyk_capable
                && let Some([c, m, y, k]) = fallback_cmyk
            {
                cmyk::Color::new(*c, *m, *y, *k).into()
            } else if ctx.cmyk_capable
                && let Some(tf) = ctx.cmm
            {
                let [cc, mm, yy, kk] = tf.srgb_to_cmyk(fallback.r, fallback.g, fallback.b);
                cmyk::Color::new(cc, mm, yy, kk).into()
            } else {
                rgb::Color::new(fallback.r, fallback.g, fallback.b).into()
            };
            let space = SeparationSpace::new(SeparationColorant::Custom(name.clone()), alt);
            separation::Color::new(*tint, space).into()
        }
    }
}

fn to_krilla_fill(c: &PaintColor, ctx: ColorRenderContext<'_>) -> Fill {
    Fill {
        paint: to_krilla_color(c, ctx).into(),
        opacity: NormalizedF32::new(f32::from(c.alpha()) / 255.0).unwrap_or(NormalizedF32::ONE),
        rule: FillRule::NonZero,
    }
}

fn to_krilla_stroke(c: &PaintColor, width_pt: f32, ctx: ColorRenderContext<'_>) -> Stroke {
    let width = if width_pt.is_finite() {
        width_pt.clamp(0.1, 1000.0)
    } else {
        0.1
    };
    Stroke {
        paint: to_krilla_color(c, ctx).into(),
        width,
        opacity: NormalizedF32::new(f32::from(c.alpha()) / 255.0).unwrap_or(NormalizedF32::ONE),
        ..Default::default()
    }
}

fn run_lang_override<'a>(item: &'a DrawItem, doc_lang: Option<&str>) -> Option<&'a str> {
    let DrawItem::TextRun {
        lang: Some(run_lang),
        ..
    } = item
    else {
        return None;
    };
    let trimmed = run_lang.trim();
    if trimmed.is_empty() {
        return None;
    }
    if doc_lang.is_some_and(|dl| dl.eq_ignore_ascii_case(trimmed)) {
        return None;
    }
    Some(trimmed)
}

fn wrap_ident_with_lang(ident: Identifier, lang: Option<&str>, target: &mut TagGroup) {
    if let Some(lang) = lang {
        let mut span = TagGroup::new(Tag::Span);
        span.tag.set_lang(Some(lang.to_owned()));
        span.push(ident);
        target.push(span);
    } else {
        target.push(ident);
    }
}

fn make_tag_group(tag: &SemanticTag, item: &DrawItem, is_ua1: bool) -> TagGroup {
    match tag {
        SemanticTag::Heading(level) => {
            let lvl = NonZeroU16::new(u16::from((*level).clamp(1, 6))).unwrap_or(NonZeroU16::MIN);
            let title = match item {
                DrawItem::TextRun { text, .. } if !text.trim().is_empty() => {
                    Some(text.trim().to_owned())
                }
                _ if is_ua1 => Some("Heading".to_owned()),
                _ => None,
            };
            TagGroup::new(Tag::Hn(lvl, title))
        }
        SemanticTag::Paragraph => TagGroup::new(Tag::P),
        SemanticTag::BlockQuote => TagGroup::new(Tag::BlockQuote),
        SemanticTag::Code => TagGroup::new(Tag::Code),
        SemanticTag::ListItem => TagGroup::new(Tag::LI),
        SemanticTag::ListLabel => TagGroup::new(Tag::Lbl),
        SemanticTag::ListBody => TagGroup::new(Tag::LBody),
        SemanticTag::Formula { alt } => {
            let alt_opt = if !alt.trim().is_empty() {
                Some(alt.clone())
            } else if is_ua1 {
                Some("Formula".to_owned())
            } else {
                None
            };
            TagGroup::new(Tag::Formula(alt_opt))
        }
        SemanticTag::Table => TagGroup::new(Tag::Table),
        SemanticTag::TableRow => TagGroup::new(Tag::TR),
        SemanticTag::TableHeaderCell => TagGroup::new(Tag::TH(TableHeaderScope::Column)),
        SemanticTag::TableDataCell => TagGroup::new(Tag::TD),
        SemanticTag::StructuredTableCell(cell) => table_cell_group(cell),
        SemanticTag::TableCaption { .. } => TagGroup::new(Tag::Caption),
        SemanticTag::TableFooterBackground { .. } => TagGroup::new(Tag::Section),
        SemanticTag::Figure { alt } => {
            let alt_opt = if !alt.trim().is_empty() {
                Some(alt.clone())
            } else if is_ua1 {
                Some("Figure".to_owned())
            } else {
                None
            };
            TagGroup::new(Tag::Figure(alt_opt))
        }
        SemanticTag::Footnote => TagGroup::new(Tag::Note),
        SemanticTag::List
        | SemanticTag::Section
        | SemanticTag::Document
        | SemanticTag::Artifact => TagGroup::new(Tag::Section),
    }
}

fn span_attr(span: usize) -> Option<NonZeroU32> {
    let span = u32::try_from(span).ok()?;
    NonZeroU32::new(span).filter(|value| value.get() > 1)
}

fn table_cell_group(cell: &TableCellTag) -> TagGroup {
    let rows = span_attr(cell.rowspan);
    let columns = span_attr(cell.colspan);
    if cell.header {
        let scope = match cell.header_scope {
            HeaderScope::Row => TableHeaderScope::Row,
            HeaderScope::Column => TableHeaderScope::Column,
        };
        TagGroup::new(Tag::TH(scope).with_row_span(rows).with_col_span(columns))
    } else {
        TagGroup::new(Tag::TD.with_row_span(rows).with_col_span(columns))
    }
}

struct TaggedTableRow {
    cells: BTreeMap<usize, TagGroup>,
    all_col_header: bool,
}

struct TaggedTable {
    id: usize,
    caption: Option<TagGroup>,
    rows: BTreeMap<usize, TaggedTableRow>,
}

impl TaggedTable {
    fn new(id: usize) -> Self {
        Self {
            id,
            caption: None,
            rows: BTreeMap::new(),
        }
    }

    fn push_caption(&mut self, content: Identifier, lang: Option<&str>) {
        let cap = self
            .caption
            .get_or_insert_with(|| TagGroup::new(Tag::Caption));
        wrap_ident_with_lang(content, lang, cap);
    }

    fn push(&mut self, cell: &TableCellTag, content: Identifier, lang: Option<&str>) {
        let row = self.rows.entry(cell.row).or_insert_with(|| TaggedTableRow {
            cells: BTreeMap::new(),
            all_col_header: true,
        });
        row.all_col_header &= cell.header && cell.header_scope == HeaderScope::Column;
        let cell_group = row
            .cells
            .entry(cell.column)
            .or_insert_with(|| table_cell_group(cell));
        wrap_ident_with_lang(content, lang, cell_group);
    }

    fn finish(self, footer_rows: &BTreeSet<(usize, usize)>) -> TagGroup {
        let mut table = TagGroup::new(Tag::Table);
        // ISO 32000-1 Table 337 & PDF/UA-1 Clause 7.5 require Caption first inside Table.
        if let Some(cap) = self.caption {
            table.push(cap);
        }
        let mut thead_rows = Vec::new();
        let mut tbody_rows = Vec::new();
        let mut tfoot_rows = Vec::new();
        let mut in_leading_header = true;
        for (row_idx, row_data) in self.rows {
            let mut tr = TagGroup::new(Tag::TR);
            for cell in row_data.cells.into_values() {
                tr.push(cell);
            }
            if footer_rows.contains(&(self.id, row_idx)) {
                in_leading_header = false;
                tfoot_rows.push(tr);
            } else if in_leading_header && row_data.all_col_header {
                thead_rows.push(tr);
            } else {
                in_leading_header = false;
                tbody_rows.push(tr);
            }
        }
        if tbody_rows.is_empty() && tfoot_rows.is_empty() {
            for tr in thead_rows {
                table.push(tr);
            }
        } else if !thead_rows.is_empty() || !tfoot_rows.is_empty() {
            if !thead_rows.is_empty() {
                let mut thead = TagGroup::new(Tag::THead);
                for tr in thead_rows {
                    thead.push(tr);
                }
                table.push(thead);
            }
            if !tbody_rows.is_empty() {
                let mut tbody = TagGroup::new(Tag::TBody);
                for tr in tbody_rows {
                    tbody.push(tr);
                }
                table.push(tbody);
            }
            if !tfoot_rows.is_empty() {
                let mut tfoot = TagGroup::new(Tag::TFoot);
                for tr in tfoot_rows {
                    tfoot.push(tr);
                }
                table.push(tfoot);
            }
        } else {
            for tr in tbody_rows {
                table.push(tr);
            }
        }
        table
    }
}

/// Accumulates contiguous list labels/bodies into a proper PDF/UA-1 `L -> LI -> (Lbl, LBody)` tree.
struct TaggedList {
    items: Vec<TagGroup>,
    current_li: Option<(Option<TagGroup>, Option<TagGroup>)>,
}

impl TaggedList {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            current_li: None,
        }
    }

    fn flush_current_li(&mut self) {
        if let Some((lbl, lbody)) = self.current_li.take() {
            let mut li = TagGroup::new(Tag::LI);
            if let Some(lbl) = lbl {
                li.push(lbl);
            }
            if let Some(lbody) = lbody {
                li.push(lbody);
            }
            self.items.push(li);
        }
    }

    fn push_label(&mut self, ident: Identifier, lang: Option<&str>) {
        self.flush_current_li();
        let mut lbl = TagGroup::new(Tag::Lbl);
        wrap_ident_with_lang(ident, lang, &mut lbl);
        self.current_li = Some((Some(lbl), None));
    }

    fn push_body(&mut self, ident: Identifier, lang: Option<&str>) {
        let entry = self.current_li.get_or_insert((None, None));
        let lbody = entry.1.get_or_insert_with(|| TagGroup::new(Tag::LBody));
        wrap_ident_with_lang(ident, lang, lbody);
    }

    fn push_legacy_item(&mut self, ident: Identifier, lang: Option<&str>) {
        self.flush_current_li();
        let mut li = TagGroup::new(Tag::LI);
        wrap_ident_with_lang(ident, lang, &mut li);
        self.items.push(li);
    }

    fn finish(mut self) -> TagGroup {
        self.flush_current_li();
        let mut list = TagGroup::new(Tag::L(ListNumbering::None));
        for li in self.items {
            list.push(li);
        }
        list
    }
}

fn build_krilla_glyphs(
    glyphs: &[ShapedGlyph],
    text: &str,
    font_size_pt: f32,
    skip_notdef: bool,
) -> Vec<KrillaGlyph> {
    if glyphs.is_empty() || !font_size_pt.is_finite() || font_size_pt <= 0.0 {
        return Vec::new();
    }
    let inv = 1.0 / font_size_pt;
    let text_len = text.len();

    // Precompute sorted unique cluster start offsets to assign valid UTF-8 byte ranges.
    let mut clusters: Vec<usize> = glyphs
        .iter()
        .map(|g| (g.cluster as usize).min(text_len))
        .collect();
    clusters.sort_unstable();
    clusters.dedup();

    glyphs
        .iter()
        .filter(|g| {
            (!skip_notdef || g.glyph_id != 0)
                && g.glyph_id <= u32::from(u16::MAX)
                && g.x_advance_pt.is_finite()
                && g.y_advance_pt.is_finite()
                && g.x_offset_pt.is_finite()
                && g.y_offset_pt.is_finite()
        })
        .map(|g| {
            let start = (g.cluster as usize).min(text_len);
            let end = match clusters.binary_search(&start) {
                Ok(pos) => clusters.get(pos + 1).copied().unwrap_or(text_len),
                Err(_) => text_len,
            };
            let range =
                if start <= end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                    start..end
                } else {
                    0..text_len
                };
            KrillaGlyph::new(
                GlyphId::new(g.glyph_id),
                g.x_advance_pt * inv,
                g.x_offset_pt * inv,
                g.y_offset_pt * inv,
                g.y_advance_pt * inv,
                range,
                None,
            )
        })
        .collect()
}

fn push_circle_path(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32) {
    // 4-segment cubic Bezier approximation of a circle.
    const K: f32 = 0.552_284_8;
    let kr = K * r;
    pb.move_to(cx + r, cy);
    pb.cubic_to(cx + r, cy + kr, cx + kr, cy + r, cx, cy + r);
    pb.cubic_to(cx - kr, cy + r, cx - r, cy + kr, cx - r, cy);
    pb.cubic_to(cx - r, cy - kr, cx - kr, cy - r, cx, cy - r);
    pb.cubic_to(cx + kr, cy - r, cx + r, cy - kr, cx + r, cy);
    pb.close();
}

fn push_rounded_rect_path(pb: &mut PathBuilder, rect: crate::layout::RectPt, radius_pt: f32) {
    let r = radius_pt.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
    if r <= 0.05 {
        if let Some(rr) = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
            pb.push_rect(rr);
        }
        return;
    }
    const K: f32 = 0.552_284_8;
    let kr = K * r;
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;

    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + kr, y0, x1, y0 + r - kr, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + kr, x1 - r + kr, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - kr, y1, x0, y1 - r + kr, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - kr, x0 + r - kr, y0, x0 + r, y0);
    pb.close();
}

/// Specification of a single spot color patch for commercial color bars.
struct SpotSwatch {
    name: String,
    fallback_rgb: crate::inline::ColorRgba,
    fallback_cmyk: Option<[u8; 4]>,
}

fn collect_document_spots(tree: &FragmentTree) -> Vec<SpotSwatch> {
    let mut map: BTreeMap<String, (crate::inline::ColorRgba, Option<[u8; 4]>)> = BTreeMap::new();
    let mut visit = |c: &PaintColor| {
        if let PaintColor::Spot {
            name,
            fallback,
            fallback_cmyk,
            ..
        } = c
        {
            map.entry(name.clone())
                .or_insert((*fallback, *fallback_cmyk));
        }
    };
    for page in &tree.pages {
        for ti in &page.items {
            match &ti.item {
                DrawItem::Rect { fill, stroke, .. }
                | DrawItem::RoundedRect { fill, stroke, .. }
                | DrawItem::Path { fill, stroke, .. } => {
                    if let Some(f) = fill {
                        visit(f);
                    }
                    if let Some((s, _)) = stroke {
                        visit(s);
                    }
                }
                DrawItem::Line { color, .. } | DrawItem::TextRun { color, .. } => visit(color),
                _ => {}
            }
        }
    }
    map.into_iter()
        .map(|(name, (fallback_rgb, fallback_cmyk))| SpotSwatch {
            name,
            fallback_rgb,
            fallback_cmyk,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn draw_print_marks(
    surface: &mut Surface<'_>,
    marks: crate::style::PageMarks,
    style: MarkStyle,
    fold_marks_x: &[f32],
    offset: f32,
    bleed: f32,
    trim_w: f32,
    trim_h: f32,
    media_w: f32,
    media_h: f32,
    ctx: ColorRenderContext<'_>,
    prepress: &PrepressOptions,
    spots: &[SpotSwatch],
    page_info_text: Option<&str>,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    is_validated: bool,
) {
    let reg_color = registration_krilla_color(ctx.cmyk_capable);
    let stroke_w = match style {
        MarkStyle::Japanese => JP_TONBO_STROKE_PT,
        MarkStyle::Western => 0.35,
    };
    let stroke = Stroke {
        paint: reg_color.clone().into(),
        width: stroke_w,
        opacity: NormalizedF32::ONE,
        line_cap: LineCap::Butt,
        ..Default::default()
    };

    let x0 = offset;
    let x1 = offset + trim_w;
    let y0 = offset;
    let y1 = offset + trim_h;
    let mut pb = PathBuilder::new();

    match style {
        MarkStyle::Western => {
            if marks.crop {
                let gap = bleed + 2.0;
                let len = 12.0_f32;

                // Top-left
                pb.move_to(x0 - gap - len, y0);
                pb.line_to(x0 - gap, y0);
                pb.move_to(x0, y0 - gap - len);
                pb.line_to(x0, y0 - gap);

                // Top-right
                pb.move_to(x1 + gap, y0);
                pb.line_to(x1 + gap + len, y0);
                pb.move_to(x1, y0 - gap - len);
                pb.line_to(x1, y0 - gap);

                // Bottom-left
                pb.move_to(x0 - gap - len, y1);
                pb.line_to(x0 - gap, y1);
                pb.move_to(x0, y1 + gap);
                pb.line_to(x0, y1 + gap + len);

                // Bottom-right
                pb.move_to(x1 + gap, y1);
                pb.line_to(x1 + gap + len, y1);
                pb.move_to(x1, y1 + gap);
                pb.line_to(x1, y1 + gap + len);
            }

            if marks.cross {
                let r = 3.0_f32;
                let arm = 5.0_f32;
                let pad_half = (offset - bleed) * 0.5;
                let centers = [
                    (media_w * 0.5, pad_half),
                    (media_w * 0.5, media_h - pad_half),
                    (pad_half, media_h * 0.5),
                    (media_w - pad_half, media_h * 0.5),
                ];
                for (cx, cy) in centers {
                    push_circle_path(&mut pb, cx, cy, r);
                    pb.move_to(cx - arm, cy);
                    pb.line_to(cx + arm, cy);
                    pb.move_to(cx, cy - arm);
                    pb.line_to(cx, cy + arm);
                }
            }
        }
        MarkStyle::Japanese => {
            let len = JP_TONBO_LEN_PT;
            if marks.crop {
                if bleed > 0.01 {
                    let b = bleed;
                    // Top-left double L-shaped corner tonbo (inner trim + outer bleed)
                    pb.move_to(x0 - b - len, y0);
                    pb.line_to(x0 - b, y0);
                    pb.move_to(x0 - b, y0 - b - len);
                    pb.line_to(x0 - b, y0);
                    pb.move_to(x0, y0 - b - len);
                    pb.line_to(x0, y0 - b);
                    pb.move_to(x0 - b - len, y0 - b);
                    pb.line_to(x0, y0 - b);

                    // Top-right
                    pb.move_to(x1 + b, y0);
                    pb.line_to(x1 + b + len, y0);
                    pb.move_to(x1 + b, y0 - b - len);
                    pb.line_to(x1 + b, y0);
                    pb.move_to(x1, y0 - b - len);
                    pb.line_to(x1, y0 - b);
                    pb.move_to(x1, y0 - b);
                    pb.line_to(x1 + b + len, y0 - b);

                    // Bottom-left
                    pb.move_to(x0 - b - len, y1);
                    pb.line_to(x0 - b, y1);
                    pb.move_to(x0 - b, y1);
                    pb.line_to(x0 - b, y1 + b + len);
                    pb.move_to(x0, y1 + b);
                    pb.line_to(x0, y1 + b + len);
                    pb.move_to(x0 - b - len, y1 + b);
                    pb.line_to(x0, y1 + b);

                    // Bottom-right
                    pb.move_to(x1 + b, y1);
                    pb.line_to(x1 + b + len, y1);
                    pb.move_to(x1 + b, y1);
                    pb.line_to(x1 + b, y1 + b + len);
                    pb.move_to(x1, y1 + b);
                    pb.line_to(x1, y1 + b + len);
                    pb.move_to(x1, y1 + b);
                    pb.line_to(x1 + b + len, y1 + b);
                } else {
                    // Bleed == 0 fallback: single-line corner marks offset 3mm outside trim box.
                    let gap = 3.0 * MM_TO_PT;
                    let slen = len - gap;
                    // Top-left
                    pb.move_to(x0 - gap - slen, y0);
                    pb.line_to(x0 - gap, y0);
                    pb.move_to(x0, y0 - gap - slen);
                    pb.line_to(x0, y0 - gap);
                    // Top-right
                    pb.move_to(x1 + gap, y0);
                    pb.line_to(x1 + gap + slen, y0);
                    pb.move_to(x1, y0 - gap - slen);
                    pb.line_to(x1, y0 - gap);
                    // Bottom-left
                    pb.move_to(x0 - gap - slen, y1);
                    pb.line_to(x0 - gap, y1);
                    pb.move_to(x0, y1 + gap);
                    pb.line_to(x0, y1 + gap + slen);
                    // Bottom-right
                    pb.move_to(x1 + gap, y1);
                    pb.line_to(x1 + gap + slen, y1);
                    pb.move_to(x1, y1 + gap);
                    pb.line_to(x1, y1 + gap + slen);
                }
            }

            if marks.cross {
                let b = bleed;
                let d_c = b + len * 0.5;
                let s_long_h = (12.0 * MM_TO_PT).min((trim_w * 0.25).max(3.0 * MM_TO_PT));
                let s_long_v = (12.0 * MM_TO_PT).min((trim_h * 0.25).max(3.0 * MM_TO_PT));
                let r_c = 1.5 * MM_TO_PT;
                let mx = x0 + trim_w * 0.5;
                let my = y0 + trim_h * 0.5;
                let center_has_fold = fold_marks_x
                    .iter()
                    .any(|&fx| (fx - trim_w * 0.5).abs() < 0.5);

                // Top center tonbo
                let tc_y = y0 - d_c;
                pb.move_to(mx - s_long_h, tc_y);
                pb.line_to(mx + s_long_h, tc_y);
                if !center_has_fold {
                    pb.move_to(mx, y0 - b - len);
                    pb.line_to(mx, y0 - b);
                }
                push_circle_path(&mut pb, mx, tc_y, r_c);

                // Bottom center tonbo
                let bc_y = y1 + d_c;
                pb.move_to(mx - s_long_h, bc_y);
                pb.line_to(mx + s_long_h, bc_y);
                if !center_has_fold {
                    pb.move_to(mx, y1 + b);
                    pb.line_to(mx, y1 + b + len);
                }
                push_circle_path(&mut pb, mx, bc_y, r_c);

                // Left center tonbo
                let lc_x = x0 - d_c;
                pb.move_to(lc_x, my - s_long_v);
                pb.line_to(lc_x, my + s_long_v);
                pb.move_to(x0 - b - len, my);
                pb.line_to(x0 - b, my);
                push_circle_path(&mut pb, lc_x, my, r_c);

                // Right center tonbo
                let rc_x = x1 + d_c;
                pb.move_to(rc_x, my - s_long_v);
                pb.line_to(rc_x, my + s_long_v);
                pb.move_to(x1 + b, my);
                pb.line_to(x1 + b + len, my);
                push_circle_path(&mut pb, rc_x, my, r_c);
            }
        }
    }

    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(stroke));
        surface.draw_path(&path);
    }

    // Registration-color dashed spine fold/crease marks (折りトンボ) strictly outside /BleedBox.
    if !fold_marks_x.is_empty() && offset > bleed + 2.0 {
        let mut fold_pb = PathBuilder::new();
        let (gap, len) = match style {
            MarkStyle::Japanese => (bleed, JP_TONBO_LEN_PT.min((offset - bleed).max(0.0))),
            MarkStyle::Western => (bleed + 2.0, 12.0_f32.min((offset - bleed - 2.0).max(0.0))),
        };
        if len > 0.5 {
            for &fx in fold_marks_x {
                if fx > 0.0 && fx < trim_w {
                    let x = x0 + fx;
                    fold_pb.move_to(x, y0 - gap - len);
                    fold_pb.line_to(x, y0 - gap);
                    fold_pb.move_to(x, y1 + gap);
                    fold_pb.line_to(x, y1 + gap + len);
                }
            }
        }
        if let Some(path) = fold_pb.finish() {
            let fold_stroke = Stroke {
                paint: reg_color.clone().into(),
                width: stroke_w,
                opacity: NormalizedF32::ONE,
                line_cap: LineCap::Butt,
                dash: Some(StrokeDash {
                    array: vec![3.0, 2.0],
                    offset: 0.0,
                }),
                ..Default::default()
            };
            surface.set_fill(None);
            surface.set_stroke(Some(fold_stroke));
            surface.draw_path(&path);
        }
    }

    // Optional CMYK + spot color bars placed in the top mark margin left of center tonbo.
    if prepress.color_bars {
        let patch = 3.5 * MM_TO_PT;
        let start_x = x0 + 2.0 * MM_TO_PT;
        let max_x = x0 + trim_w * 0.5 - 15.0 * MM_TO_PT;
        let bar_y = (y0 - bleed - 6.5 * MM_TO_PT).max(1.5 * MM_TO_PT);
        let mut swatches: Vec<Color> = if ctx.cmyk_capable {
            vec![
                cmyk::Color::new(255, 0, 0, 0).into(),
                cmyk::Color::new(0, 255, 0, 0).into(),
                cmyk::Color::new(0, 0, 255, 0).into(),
                cmyk::Color::new(0, 0, 0, 255).into(),
                cmyk::Color::new(128, 0, 0, 0).into(),
                cmyk::Color::new(0, 128, 0, 0).into(),
                cmyk::Color::new(0, 0, 128, 0).into(),
                cmyk::Color::new(0, 0, 0, 128).into(),
            ]
        } else {
            vec![
                rgb::Color::new(0, 174, 239).into(),
                rgb::Color::new(236, 0, 140).into(),
                rgb::Color::new(255, 242, 0).into(),
                rgb::Color::new(0, 0, 0).into(),
            ]
        };
        for sp in spots {
            let alt = if ctx.cmyk_capable
                && let Some([c, m, y, k]) = sp.fallback_cmyk
            {
                cmyk::Color::new(c, m, y, k).into()
            } else {
                rgb::Color::new(sp.fallback_rgb.r, sp.fallback_rgb.g, sp.fallback_rgb.b).into()
            };
            let space = SeparationSpace::new(SeparationColorant::Custom(sp.name.clone()), alt);
            swatches.push(separation::Color::new(255, space).into());
        }
        let border_stroke = Stroke {
            paint: reg_color.clone().into(),
            width: 0.25,
            opacity: NormalizedF32::ONE,
            ..Default::default()
        };
        for (i, swatch_col) in swatches.into_iter().enumerate() {
            let px = start_x + (i as f32) * patch;
            if px + patch > max_x {
                break;
            }
            if let Some(r) = Rect::from_xywh(px, bar_y, patch, patch) {
                let mut spb = PathBuilder::new();
                spb.push_rect(r);
                if let Some(path) = spb.finish() {
                    surface.set_fill(Some(Fill {
                        paint: swatch_col.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(Some(border_stroke.clone()));
                    surface.draw_path(&path);
                }
            }
        }
    }

    // Optional registration-color page info slug in the bottom mark margin.
    if prepress.page_info
        && let Some(info_text) = page_info_text
        && !info_text.is_empty()
        && let Some(font) = krilla_fonts.first()
    {
        let slug_size = 5.5_f32;
        let run = fonts.shape_run(crate::font::FontId(0), info_text, slug_size);
        let kg = build_krilla_glyphs(&run.glyphs, info_text, slug_size, is_validated);
        if !kg.is_empty() {
            let slug_x = x0 + 2.0 * MM_TO_PT;
            let slug_y = (y1 + bleed + 7.0 * MM_TO_PT).min(media_h - 1.5 * MM_TO_PT);
            surface.set_fill(Some(Fill {
                paint: reg_color.into(),
                opacity: NormalizedF32::ONE,
                rule: FillRule::NonZero,
            }));
            surface.set_stroke(None);
            surface.draw_glyphs(
                Point::from_xy(slug_x, slug_y),
                &kg,
                font.clone(),
                info_text,
                slug_size,
                false,
            );
        }
    }
}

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

type VarFontCacheKey = (usize, Vec<([u8; 4], i32)>);
type VarFontCache = BTreeMap<VarFontCacheKey, Font>;

/// Maximum distinct variable font instances cached/embedded per PDF document.
const MAX_VAR_FONT_INSTANCES: usize = 64;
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

fn resolve_krilla_font(
    font_id: usize,
    variations: &[FontVariation],
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    var_font_cache: &mut VarFontCache,
) -> Option<Font> {
    let base = krilla_fonts.get(font_id)?;
    if variations.is_empty() {
        return Some(base.clone());
    }
    let key_coords: Vec<([u8; 4], i32)> = variations
        .iter()
        .map(|v| (v.tag, (v.value * 16.0).round() as i32))
        .collect();
    let cache_key = (font_id, key_coords);
    if let Some(cached) = var_font_cache.get(&cache_key) {
        return Some(cached.clone());
    }
    if var_font_cache.len() >= MAX_VAR_FONT_INSTANCES {
        return Some(base.clone());
    }
    let face = fonts.faces().get(font_id)?;
    let krilla_coords: Vec<(FontTag, f32)> = variations
        .iter()
        .map(|v| (FontTag::new(&v.tag), v.value))
        .collect();
    let inst = Font::new_variable(
        Arc::clone(&face.data).into(),
        face.face_index,
        &krilla_coords,
    )
    .unwrap_or_else(|| base.clone());
    var_font_cache.insert(cache_key, inst.clone());
    Some(inst)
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
    let mut var_font_cache: VarFontCache = BTreeMap::new();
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
    let mut tag_tree = TagTree::new();
    let mut doc_group = TagGroup::new(Tag::Part);
    let mut table_tags: Option<TaggedTable> = None;
    let mut table_footer_rows: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut list_tags: Option<TaggedList> = None;
    // PDF/UA nesting follows the last emitted heading, even across pages. Returning
    // to H1 must reset the next permitted level, including for generated indexes.
    let mut previous_heading_level: u8 = 0;
    let mut active_heading: Option<(u8, u8)> = None;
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
            match &tagged.item {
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
                    continue;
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
                    continue;
                }
                DrawItem::ClipPop => {
                    if let Some((_, pushed)) = gfx_stack.pop()
                        && pushed
                    {
                        surface.pop();
                    }
                    continue;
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
                    continue;
                }
                DrawItem::TransformPop => {
                    if let Some((_, pushed)) = gfx_stack.pop()
                        && pushed
                    {
                        surface.pop();
                    }
                    continue;
                }
                DrawItem::BlendModePush { mode } => {
                    let pushed = if *mode != BlendMode::Normal {
                        surface.push_blend_mode(to_krilla_blend_mode(*mode));
                        true
                    } else {
                        false
                    };
                    gfx_stack.push((false, pushed));
                    continue;
                }
                DrawItem::BlendModePop => {
                    if let Some((_, pushed)) = gfx_stack.pop()
                        && pushed
                    {
                        surface.pop();
                    }
                    continue;
                }
                DrawItem::PrepressPush {
                    overprint,
                    processing_step,
                } => {
                    prepress_stack.push((*overprint, processing_step.clone()));
                    continue;
                }
                DrawItem::PrepressPop => {
                    prepress_stack.pop();
                    continue;
                }
                _ => {}
            }

            if let SemanticTag::TableFooterBackground { table, row } = tagged.tag {
                table_footer_rows.insert((table, row));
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
                        &mut var_font_cache,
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
                    &mut var_font_cache,
                    is_validated,
                    #[cfg(feature = "svg")]
                    &usvg_fontdb,
                    #[cfg(feature = "svg")]
                    svg_settings,
                );
            }

            if effective_links
                && let DrawItem::TextRun {
                    x,
                    baseline_y,
                    font_size_pt,
                    text,
                    advance_pt,
                    rotation_deg,
                    glyphs,
                    href: Some(url),
                    ..
                } = &tagged.item
            {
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
                        page_links.push((rect, target, alt));
                    }
                }
            }

            if effective_tagged {
                surface.end_tagged();
                if !is_artifact && let Some(ident) = ident {
                    let lang_override = run_lang_override(&tagged.item, effective_lang.as_deref());
                    let table_item_id = match &tagged.tag {
                        SemanticTag::StructuredTableCell(cell) => Some(cell.table),
                        SemanticTag::TableCaption { table } => Some(*table),
                        _ => None,
                    };
                    let is_list_tag = matches!(
                        tagged.tag,
                        SemanticTag::ListLabel | SemanticTag::ListBody | SemanticTag::ListItem
                    );
                    if let Some(table) = &table_tags
                        && table_item_id.is_none_or(|tid| tid != table.id)
                        && let Some(table) = table_tags.take()
                    {
                        doc_group.push(table.finish(&table_footer_rows));
                    }
                    if !is_list_tag && let Some(list) = list_tags.take() {
                        doc_group.push(list.finish());
                    }
                    if let SemanticTag::StructuredTableCell(cell) = &tagged.tag {
                        table_tags
                            .get_or_insert_with(|| TaggedTable::new(cell.table))
                            .push(cell, ident, lang_override);
                    } else if let SemanticTag::TableCaption { table } = &tagged.tag {
                        table_tags
                            .get_or_insert_with(|| TaggedTable::new(*table))
                            .push_caption(ident, lang_override);
                    } else if is_list_tag {
                        let list = list_tags.get_or_insert_with(TaggedList::new);
                        match tagged.tag {
                            SemanticTag::ListLabel => list.push_label(ident, lang_override),
                            SemanticTag::ListBody => list.push_body(ident, lang_override),
                            _ => list.push_legacy_item(ident, lang_override),
                        }
                    } else {
                        let effective_tag = match (&tagged.tag, is_ua1) {
                            (SemanticTag::Heading(level), true) => {
                                let raw = (*level).clamp(1, 6);
                                let clamped = match active_heading {
                                    Some((prev_raw, prev_clamped)) if prev_raw == raw => {
                                        prev_clamped
                                    }
                                    _ => {
                                        let allowed_max =
                                            previous_heading_level.saturating_add(1).min(6);
                                        let c = raw.min(allowed_max);
                                        previous_heading_level = c;
                                        active_heading = Some((raw, c));
                                        c
                                    }
                                };
                                SemanticTag::Heading(clamped)
                            }
                            _ => {
                                active_heading = None;
                                tagged.tag.clone()
                            }
                        };
                        let mut group = make_tag_group(&effective_tag, &tagged.item, is_ua1);
                        if let Some(lang) = lang_override {
                            group.tag.set_lang(Some(lang.to_owned()));
                        }
                        group.push(ident);
                        doc_group.push(group);
                    }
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
                doc_group.push(link_group);
            } else {
                page.add_annotation(annot);
            }
        }

        page.finish();
    }

    if effective_tagged {
        if let Some(table) = table_tags {
            doc_group.push(table.finish(&table_footer_rows));
        }
        if let Some(list) = list_tags {
            doc_group.push(list.finish());
        }
        tag_tree.push(doc_group);
        doc.set_tag_tree(tag_tree);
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

    let raster_cmm = if prepress.convert_rgb_to_cmyk {
        cmm_transform.as_ref()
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
        let title = effective_title.as_deref().unwrap_or("Untitled Document");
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
            &prepress_tags,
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
            &prepress_tags,
            None,
            raster_cmm,
            prepress.separation_plate,
        );
    }

    Ok(bytes)
}

#[allow(clippy::too_many_arguments)]
fn draw_item_onto_surface(
    surface: &mut Surface<'_>,
    item: &DrawItem,
    color_ctx: ColorRenderContext<'_>,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    var_font_cache: &mut VarFontCache,
    is_validated: bool,
    #[cfg(feature = "svg")] usvg_fontdb: &std::sync::Arc<usvg::fontdb::Database>,
    #[cfg(feature = "svg")] svg_settings: SvgSettings,
) {
    match item {
        DrawItem::Rect { rect, fill, stroke } => {
            // `krilla::surface::Surface::draw_path` falls back to a solid black fill
            // when both `fill` and `stroke` are `None`. Skip unpainted rectangles.
            if rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()) {
                let mut pb = PathBuilder::new();
                if let Some(r) = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
                    pb.push_rect(r);
                    if let Some(path) = pb.finish() {
                        surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                        surface.set_stroke(
                            stroke
                                .as_ref()
                                .map(|(c, w)| to_krilla_stroke(c, *w, color_ctx)),
                        );
                        surface.draw_path(&path);
                    }
                }
            }
        }
        DrawItem::RoundedRect {
            rect,
            radius_pt,
            fill,
            stroke,
        } => {
            if rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()) {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                    surface.set_stroke(
                        stroke
                            .as_ref()
                            .map(|(c, w)| to_krilla_stroke(c, *w, color_ctx)),
                    );
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width_pt,
        } => {
            if x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
                && width_pt.is_finite()
            {
                let mut pb = PathBuilder::new();
                pb.move_to(*x1, *y1);
                pb.line_to(*x2, *y2);
                if let Some(path) = pb.finish() {
                    surface.set_fill(None);
                    surface.set_stroke(Some(to_krilla_stroke(color, *width_pt, color_ctx)));
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::Path {
            commands,
            fill,
            stroke,
        } => {
            if !commands.is_empty() && (fill.is_some() || stroke.is_some()) {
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
                    surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                    surface.set_stroke(stroke.as_ref().map(|(c, w)| {
                        let mut s = to_krilla_stroke(c, *w, color_ctx);
                        s.line_cap = LineCap::Round;
                        s.line_join = LineJoin::Miter;
                        s.miter_limit = 4.0;
                        s
                    }));
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::TextRun {
            x,
            baseline_y,
            font_id,
            font_size_pt,
            color,
            text,
            glyphs,
            rotation_deg,
            font_variations,
            ..
        } => {
            if x.is_finite()
                && baseline_y.is_finite()
                && font_size_pt.is_finite()
                && *font_size_pt > 0.0
                && rotation_deg.is_finite()
                && let Some(font) = resolve_krilla_font(
                    font_id.0,
                    font_variations,
                    fonts,
                    krilla_fonts,
                    var_font_cache,
                )
                && !glyphs.is_empty()
            {
                let has_beyond_64k = glyphs.iter().any(|g| g.glyph_id > u32::from(u16::MAX));
                let has_colr_table = fonts.has_colr_table(*font_id);
                if !has_beyond_64k && !has_colr_table {
                    let kg = build_krilla_glyphs(glyphs, text, *font_size_pt, is_validated);
                    if !kg.is_empty() {
                        surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                        surface.set_stroke(None);
                        if rotation_deg.abs() > 0.01 {
                            surface.push_transform(&Transform::from_rotate_at(
                                *rotation_deg,
                                *x,
                                *baseline_y,
                            ));
                            surface.draw_glyphs(
                                Point::from_xy(*x, *baseline_y),
                                &kg,
                                font,
                                text,
                                *font_size_pt,
                                false,
                            );
                            surface.pop();
                        } else {
                            surface.draw_glyphs(
                                Point::from_xy(*x, *baseline_y),
                                &kg,
                                font,
                                text,
                                *font_size_pt,
                                false,
                            );
                        }
                    }
                } else {
                    // Beyond 64K (ISO/IEC 14496-22:2026) & OpenType COLR v0/v1 color glyph bridge:
                    // draw normal <= 65535 monochrome glyphs via CIDFont, paint COLR v0/v1 color
                    // glyphs via `skrifa::color::ColorPainter`, and render > 65535 glyphs as outlines.
                    let fg_rgba = color.to_rgba_fallback();
                    let fg_arr = [fg_rgba.r, fg_rgba.g, fg_rgba.b, fg_rgba.a];
                    let colr_cmds: Vec<Option<Vec<crate::font::ColrGlyphCmd>>> = if has_colr_table {
                        glyphs
                            .iter()
                            .map(|g| {
                                fonts.extract_colr_glyph_commands(
                                    *font_id,
                                    g.glyph_id,
                                    *font_size_pt,
                                    fg_arr,
                                    font_variations,
                                )
                            })
                            .collect()
                    } else {
                        vec![None; glyphs.len()]
                    };
                    let rotated = rotation_deg.abs() > 0.01;
                    if rotated {
                        surface.push_transform(&Transform::from_rotate_at(
                            *rotation_deg,
                            *x,
                            *baseline_y,
                        ));
                    }
                    let mut cur_x = *x;
                    let mut cur_y = *baseline_y;
                    let mut idx = 0usize;
                    while idx < glyphs.len() {
                        if glyphs[idx].glyph_id <= u32::from(u16::MAX) && colr_cmds[idx].is_none() {
                            let start = idx;
                            while idx < glyphs.len()
                                && glyphs[idx].glyph_id <= u32::from(u16::MAX)
                                && colr_cmds[idx].is_none()
                            {
                                idx += 1;
                            }
                            let chunk = &glyphs[start..idx];
                            let kg = build_krilla_glyphs(chunk, text, *font_size_pt, is_validated);
                            if !kg.is_empty() {
                                surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                                surface.set_stroke(None);
                                surface.draw_glyphs(
                                    Point::from_xy(cur_x, cur_y),
                                    &kg,
                                    font.clone(),
                                    text,
                                    *font_size_pt,
                                    false,
                                );
                            }
                            for g in chunk {
                                cur_x += g.x_advance_pt;
                                cur_y -= g.y_advance_pt;
                            }
                        } else if let Some(ref cmds) = colr_cmds[idx] {
                            let g = &glyphs[idx];
                            let ox = cur_x + g.x_offset_pt;
                            let oy = cur_y - g.y_offset_pt;
                            draw_colr_glyph_commands(
                                surface,
                                ox,
                                oy,
                                *font_size_pt,
                                cmds,
                                color_ctx,
                            );
                            cur_x += g.x_advance_pt;
                            cur_y -= g.y_advance_pt;
                            idx += 1;
                        } else {
                            let g = &glyphs[idx];
                            if let Some(cmds) = fonts.glyph_outline_commands(
                                *font_id,
                                g.glyph_id,
                                *font_size_pt,
                                font_variations,
                            ) && !cmds.is_empty()
                            {
                                let ox = cur_x + g.x_offset_pt;
                                let oy = cur_y - g.y_offset_pt;
                                let mut pb = PathBuilder::new();
                                for cmd in cmds {
                                    match cmd {
                                        crate::font::GlyphOutlineCommand::MoveTo(px, py) => {
                                            pb.move_to(ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::LineTo(px, py) => {
                                            pb.line_to(ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::QuadTo(
                                            cx,
                                            cy,
                                            px,
                                            py,
                                        ) => {
                                            pb.quad_to(ox + cx, oy - cy, ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::CurveTo(
                                            cx0,
                                            cy0,
                                            cx1,
                                            cy1,
                                            px,
                                            py,
                                        ) => {
                                            pb.cubic_to(
                                                ox + cx0,
                                                oy - cy0,
                                                ox + cx1,
                                                oy - cy1,
                                                ox + px,
                                                oy - py,
                                            );
                                        }
                                        crate::font::GlyphOutlineCommand::Close => {
                                            pb.close();
                                        }
                                    }
                                }
                                if let Some(path) = pb.finish() {
                                    surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                                    surface.set_stroke(None);
                                    surface.draw_path(&path);
                                }
                            }
                            cur_x += g.x_advance_pt;
                            cur_y -= g.y_advance_pt;
                            idx += 1;
                        }
                    }
                    if rotated {
                        surface.pop();
                    }
                }
            }
        }
        #[cfg(feature = "svg")]
        DrawItem::Svg { rect, svg_bytes } => {
            if let Some(svg_tree) =
                crate::svg_compat::parse_hardened_svg_tree(svg_bytes, usvg_fontdb.clone())
                && let Some(size) = Size::from_wh(rect.w.max(1.0), rect.h.max(1.0))
            {
                surface.push_transform(&Transform::from_translate(rect.x, rect.y));
                surface.draw_svg(&svg_tree, size, svg_settings);
                surface.pop();
            }
        }
        #[cfg(not(feature = "svg"))]
        DrawItem::Svg { .. } => {}
        DrawItem::RasterImage { rect, data, format } => {
            let interpolate = !is_validated;
            let img = match format {
                ImageFormat::Png => Image::from_png(data.clone().into(), interpolate),
                ImageFormat::Jpeg => Image::from_jpeg(data.clone().into(), interpolate),
                ImageFormat::Webp => Image::from_webp(data.clone().into(), interpolate),
            };
            if let Ok(image) = img
                && let Some(size) = Size::from_wh(rect.w.max(1.0), rect.h.max(1.0))
            {
                surface.push_transform(&Transform::from_translate(rect.x, rect.y));
                surface.draw_image(image, size);
                surface.pop();
            }
        }
        DrawItem::LinearGradient {
            rect,
            radius_pt,
            x1,
            y1,
            x2,
            y2,
            stops,
        } => {
            if rect.w > 0.0
                && rect.h > 0.0
                && stops.len() >= 2
                && x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
            {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    let krilla_stops = build_krilla_gradient_stops(stops, color_ctx);
                    let grad = LinearGradient {
                        x1: *x1,
                        y1: *y1,
                        x2: *x2,
                        y2: *y2,
                        transform: Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: krilla_stops,
                        anti_alias: true,
                    };
                    surface.set_fill(Some(Fill {
                        paint: grad.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::RadialGradient {
            rect,
            radius_pt,
            fx,
            fy,
            fr,
            cx,
            cy,
            cr,
            stops,
        } => {
            if rect.w > 0.0
                && rect.h > 0.0
                && stops.len() >= 2
                && fx.is_finite()
                && fy.is_finite()
                && fr.is_finite()
                && cx.is_finite()
                && cy.is_finite()
                && cr.is_finite()
                && *cr > 0.0
            {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    let krilla_stops = build_krilla_gradient_stops(stops, color_ctx);
                    let grad = RadialGradient {
                        fx: *fx,
                        fy: *fy,
                        fr: fr.max(0.0),
                        cx: *cx,
                        cy: *cy,
                        cr: *cr,
                        transform: Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: krilla_stops,
                        anti_alias: true,
                    };
                    surface.set_fill(Some(Fill {
                        paint: grad.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::ClipPush { .. }
        | DrawItem::ClipPathPush { .. }
        | DrawItem::ClipPop
        | DrawItem::TransformPush { .. }
        | DrawItem::TransformPop
        | DrawItem::BlendModePush { .. }
        | DrawItem::BlendModePop
        | DrawItem::PrepressPush { .. }
        | DrawItem::PrepressPop => {}
    }
}

fn to_krilla_blend_mode(mode: BlendMode) -> KrillaBlendMode {
    match mode {
        BlendMode::Normal => KrillaBlendMode::Normal,
        BlendMode::Multiply => KrillaBlendMode::Multiply,
        BlendMode::Screen => KrillaBlendMode::Screen,
        BlendMode::Overlay => KrillaBlendMode::Overlay,
        BlendMode::Darken => KrillaBlendMode::Darken,
        BlendMode::Lighten => KrillaBlendMode::Lighten,
        BlendMode::ColorDodge => KrillaBlendMode::ColorDodge,
        BlendMode::ColorBurn => KrillaBlendMode::ColorBurn,
        BlendMode::HardLight => KrillaBlendMode::HardLight,
        BlendMode::SoftLight => KrillaBlendMode::SoftLight,
        BlendMode::Difference => KrillaBlendMode::Difference,
        BlendMode::Exclusion => KrillaBlendMode::Exclusion,
        BlendMode::Hue => KrillaBlendMode::Hue,
        BlendMode::Saturation => KrillaBlendMode::Saturation,
        BlendMode::Color => KrillaBlendMode::Color,
        BlendMode::Luminosity => KrillaBlendMode::Luminosity,
    }
}

fn build_krilla_gradient_stops(
    stops: &[crate::layout::GradientStop],
    color_ctx: ColorRenderContext<'_>,
) -> Vec<Stop> {
    if let Some(plate) = color_ctx.separation_plate {
        return stops
            .iter()
            .map(|s| {
                let offset =
                    NormalizedF32::new(s.offset.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ZERO);
                let eff = s.effective_paint();
                let cmyk = resolve_cmyk_channels(&eff, color_ctx);
                let ink = plate.extract(cmyk);
                let color: Color = if color_ctx.cmyk_capable {
                    cmyk::Color::new(0, 0, 0, ink).into()
                } else {
                    let g = 255_u8.saturating_sub(ink);
                    rgb::Color::new(g, g, g).into()
                };
                Stop {
                    offset,
                    color,
                    opacity: NormalizedF32::new(f32::from(eff.alpha()) / 255.0)
                        .unwrap_or(NormalizedF32::ONE),
                }
            })
            .collect();
    }

    // `krilla` requires all stops in a single gradient to share the same color space.
    // When CMYK output is active and every stop is CMYK (or CMM / neutral K conversion is active),
    // emit a pure native DeviceCMYK shading so PDF/X-4 stays 100% CMYK with zero RGB conversion.
    let all_cmyk = color_ctx.cmyk_capable
        && (color_ctx.cmm.is_some()
            || stops.iter().all(|s| match s.effective_paint() {
                PaintColor::Cmyk { .. } => true,
                PaintColor::Rgba(rgba) => {
                    color_ctx.convert_neutral_black_to_k && rgba.r == rgba.g && rgba.g == rgba.b
                }
                PaintColor::Spot {
                    fallback_cmyk: Some(_),
                    ..
                } => true,
                _ => false,
            }));

    stops
        .iter()
        .map(|s| {
            let offset =
                NormalizedF32::new(s.offset.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ZERO);
            if all_cmyk {
                let eff = s.effective_paint();
                let [c, m, y, k] = resolve_cmyk_channels(&eff, color_ctx);
                Stop {
                    offset,
                    color: cmyk::Color::new(c, m, y, k).into(),
                    opacity: NormalizedF32::new(f32::from(eff.alpha()) / 255.0)
                        .unwrap_or(NormalizedF32::ONE),
                }
            } else {
                Stop {
                    offset,
                    color: rgb::Color::new(s.color.r, s.color.g, s.color.b).into(),
                    opacity: NormalizedF32::new(f32::from(s.color.a) / 255.0)
                        .unwrap_or(NormalizedF32::ONE),
                }
            }
        })
        .collect()
}

fn draw_layout_debug_overlay(
    surface: &mut Surface<'_>,
    page_frag: &crate::layout::PageFragment,
    trim_w: f32,
    trim_h: f32,
    color_ctx: ColorRenderContext<'_>,
) {
    use crate::{inline::ColorRgba, layout::RectPt};
    let cyan_guide = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 255,
            m: 0,
            y: 0,
            k: 0,
            a: 180,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 0,
            g: 170,
            b: 220,
            a: 180,
        })
    };
    let cyan_grid = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 255,
            m: 0,
            y: 0,
            k: 0,
            a: 90,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 0,
            g: 170,
            b: 220,
            a: 90,
        })
    };
    let overflow_fill = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 0,
            m: 255,
            y: 0,
            k: 0,
            a: 46,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 230,
            g: 20,
            b: 90,
            a: 46,
        })
    };
    let overflow_stroke = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 0,
            m: 255,
            y: 0,
            k: 0,
            a: 230,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 220,
            g: 10,
            b: 80,
            a: 230,
        })
    };

    let content_x = page_frag.margin_pt.left;
    let content_y = page_frag.margin_pt.top;
    let content_w = (trim_w - page_frag.margin_pt.left - page_frag.margin_pt.right).max(1.0);
    let content_h = (trim_h - page_frag.margin_pt.top - page_frag.margin_pt.bottom).max(1.0);

    // 1. Margin / content area dashed frame.
    let mut frame_pb = PathBuilder::new();
    push_rounded_rect_path(
        &mut frame_pb,
        RectPt {
            x: content_x,
            y: content_y,
            w: content_w,
            h: content_h,
        },
        0.0,
    );
    if let Some(path) = frame_pb.finish() {
        let mut stroke = to_krilla_stroke(&cyan_guide, 0.4, color_ctx);
        stroke.dash = Some(StrokeDash {
            array: vec![3.0, 2.0],
            offset: 0.0,
        });
        surface.set_fill(None);
        surface.set_stroke(Some(stroke));
        surface.draw_path(&path);
    }

    // 2. Active baseline grid hairlines.
    if let Some(pitch) = page_frag.baseline_grid_pt.filter(|p| *p >= 4.0) {
        let mut grid_pb = PathBuilder::new();
        let bottom = content_y + content_h;
        let mut y = content_y + pitch * 0.75;
        let mut guard = 0usize;
        while y <= bottom + 0.25 && guard < 400 {
            grid_pb.move_to(content_x, y);
            grid_pb.line_to(content_x + content_w, y);
            y += pitch;
            guard += 1;
        }
        if let Some(path) = grid_pb.finish() {
            surface.set_fill(None);
            surface.set_stroke(Some(to_krilla_stroke(&cyan_grid, 0.25, color_ctx)));
            surface.draw_path(&path);
        }
    }

    // 3. Overflow highlight markers.
    for rect in crate::layout::find_page_overflow_rects(page_frag) {
        let mut pb = PathBuilder::new();
        push_rounded_rect_path(&mut pb, rect, 0.0);
        if let Some(path) = pb.finish() {
            surface.set_fill(Some(to_krilla_fill(&overflow_fill, color_ctx)));
            surface.set_stroke(Some(to_krilla_stroke(&overflow_stroke, 0.75, color_ctx)));
            surface.draw_path(&path);
        }
    }
}

/// Draw a non-destructive Total Area Coverage (TAC) & overprint visual proof heatmap overlay.
#[allow(clippy::too_many_arguments)]
fn draw_tac_heatmap_overlay(
    surface: &mut Surface<'_>,
    page_frag: &crate::layout::PageFragment,
    trim_w: f32,
    color_ctx: ColorRenderContext<'_>,
    prepress: &PrepressOptions,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    is_validated: bool,
) {
    use crate::{inline::ColorRgba, layout::RectPt};

    let overlay_ctx = ColorRenderContext {
        separation_plate: None,
        ..color_ctx
    };
    let warn_fill = PaintColor::Rgba(ColorRgba {
        r: 245,
        g: 165,
        b: 0,
        a: 85,
    });
    let warn_stroke = PaintColor::Rgba(ColorRgba {
        r: 215,
        g: 120,
        b: 0,
        a: 230,
    });
    let err_fill = PaintColor::Rgba(ColorRgba {
        r: 220,
        g: 20,
        b: 20,
        a: 95,
    });
    let err_stroke = PaintColor::Rgba(ColorRgba {
        r: 190,
        g: 0,
        b: 0,
        a: 245,
    });
    let op_stroke = PaintColor::Rgba(ColorRgba {
        r: 0,
        g: 155,
        b: 75,
        a: 210,
    });

    let paint_tac_pct = |p: &PaintColor| -> u16 {
        let [c, m, y, k] = resolve_cmyk_channels(p, color_ctx);
        let sum = u32::from(c) + u32::from(m) + u32::from(y) + u32::from(k);
        ((sum as f32 / 255.0) * 100.0).round() as u16
    };

    let mut page_max_tac: u16 = 0;
    let mut op_stack: Vec<OverprintMode> = Vec::new();

    for tagged in &page_frag.items {
        if let DrawItem::PrepressPush { overprint, .. } = &tagged.item {
            op_stack.push(*overprint);
            continue;
        }
        if matches!(&tagged.item, DrawItem::PrepressPop) {
            op_stack.pop();
            continue;
        }
        let cur_op = op_stack.last().copied().unwrap_or(OverprintMode::Auto);
        let (bbox, max_item_tac) = match &tagged.item {
            DrawItem::Rect { rect, fill, stroke }
            | DrawItem::RoundedRect {
                rect, fill, stroke, ..
            } => {
                let mut t = 0u16;
                if let Some(f) = fill {
                    t = t.max(paint_tac_pct(f));
                }
                if let Some((sc, _)) = stroke {
                    t = t.max(paint_tac_pct(sc));
                }
                (Some(*rect), t)
            }
            DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                advance_pt,
                color,
                rotation_deg,
                glyphs,
                ..
            } => {
                let t = paint_tac_pct(color);
                let rect = if vertical_advance(*rotation_deg, glyphs) {
                    RectPt {
                        x: *x - *font_size_pt * 0.5,
                        y: *baseline_y,
                        w: *font_size_pt,
                        h: advance_pt.max(*font_size_pt),
                    }
                } else {
                    RectPt {
                        x: *x,
                        y: *baseline_y - *font_size_pt * 0.85,
                        w: advance_pt.max(*font_size_pt * 0.5),
                        h: *font_size_pt * 1.1,
                    }
                };
                (Some(rect), t)
            }
            DrawItem::LinearGradient { rect, stops, .. }
            | DrawItem::RadialGradient { rect, stops, .. } => {
                let t = stops
                    .iter()
                    .map(|s| paint_tac_pct(&s.effective_paint()))
                    .max()
                    .unwrap_or(0);
                (Some(*rect), t)
            }
            _ => (None, 0),
        };
        page_max_tac = page_max_tac.max(max_item_tac);
        if let Some(rect) = bbox
            && rect.w > 0.0
            && rect.h > 0.0
        {
            if max_item_tac > prepress.tac_error_pct {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    surface.set_fill(Some(to_krilla_fill(&err_fill, overlay_ctx)));
                    surface.set_stroke(Some(to_krilla_stroke(&err_stroke, 0.9, overlay_ctx)));
                    surface.draw_path(&path);
                }
            } else if max_item_tac > prepress.tac_warning_pct {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    surface.set_fill(Some(to_krilla_fill(&warn_fill, overlay_ctx)));
                    surface.set_stroke(Some(to_krilla_stroke(&warn_stroke, 0.75, overlay_ctx)));
                    surface.draw_path(&path);
                }
            }
            if matches!(
                cur_op,
                OverprintMode::Fill | OverprintMode::Stroke | OverprintMode::All
            ) {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    let mut st = to_krilla_stroke(&op_stroke, 0.6, overlay_ctx);
                    st.dash = Some(StrokeDash {
                        array: vec![2.5, 1.5],
                        offset: 0.0,
                    });
                    surface.set_fill(None);
                    surface.set_stroke(Some(st));
                    surface.draw_path(&path);
                }
            }
        }
    }

    // Legend banner in top trim margin.
    let legend = format!(
        "TAC HEATMAP  Warn >{}% (Amber)  Err >{}% (Red)  Overprint (Green)  Page Max: {}%",
        prepress.tac_warning_pct, prepress.tac_error_pct, page_max_tac
    );
    let banner_rect = RectPt {
        x: 6.0,
        y: 4.0,
        w: (trim_w - 12.0).max(40.0),
        h: 11.0,
    };
    let mut pb = PathBuilder::new();
    push_rounded_rect_path(&mut pb, banner_rect, 2.0);
    if let Some(path) = pb.finish() {
        let bg = PaintColor::Rgba(ColorRgba {
            r: 25,
            g: 25,
            b: 28,
            a: 215,
        });
        surface.set_fill(Some(to_krilla_fill(&bg, overlay_ctx)));
        surface.set_stroke(None);
        surface.draw_path(&path);
    }
    if let Some(fid) = fonts.select_font_for_char_family('A', None, false, false, false)
        && let Some(kfont) = krilla_fonts.get(fid.0)
    {
        let shaped = fonts.shape_run(fid, &legend, 6.5);
        let glyphs = build_krilla_glyphs(&shaped.glyphs, &legend, 6.5, is_validated);
        let white = PaintColor::Rgba(ColorRgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        });
        surface.set_fill(Some(to_krilla_fill(&white, overlay_ctx)));
        surface.set_stroke(None);
        surface.draw_glyphs(
            Point::from_xy(10.0, 11.8),
            &glyphs,
            kfont.clone(),
            &legend,
            6.5,
            false,
        );
    }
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

/// Paint OpenType `COLR` v0/v1 vector glyph commands (in Y-up `pt` coordinates) onto `surface`,
/// honoring `color_ctx` (CMM RGB→CMYK separation & single-plate proofs).
fn draw_colr_glyph_commands(
    surface: &mut Surface<'_>,
    ox: f32,
    oy: f32,
    font_size_pt: f32,
    cmds: &[crate::font::ColrGlyphCmd],
    color_ctx: ColorRenderContext<'_>,
) {
    use crate::{
        font::{ColrBrush, ColrExtend, ColrGlyphCmd, ColrStop, GlyphOutlineCommand},
        inline::ColorRgba,
        layout::GradientStop,
    };

    let build_outline_path = |outline: &[GlyphOutlineCommand]| -> Option<krilla::geom::Path> {
        let mut pb = PathBuilder::new();
        for cmd in outline {
            match *cmd {
                GlyphOutlineCommand::MoveTo(px, py) => pb.move_to(px, py),
                GlyphOutlineCommand::LineTo(px, py) => pb.line_to(px, py),
                GlyphOutlineCommand::QuadTo(cx, cy, px, py) => pb.quad_to(cx, cy, px, py),
                GlyphOutlineCommand::CurveTo(cx0, cy0, cx1, cy1, px, py) => {
                    pb.cubic_to(cx0, cy0, cx1, cy1, px, py);
                }
                GlyphOutlineCommand::Close => pb.close(),
            }
        }
        pb.finish()
    };

    let to_spread = |ext: ColrExtend| -> SpreadMethod {
        match ext {
            ColrExtend::Pad => SpreadMethod::Pad,
            ColrExtend::Repeat => SpreadMethod::Repeat,
            ColrExtend::Reflect => SpreadMethod::Reflect,
        }
    };

    let to_grad_stops = |stops: &[ColrStop]| -> Vec<Stop> {
        let gs: Vec<GradientStop> = stops
            .iter()
            .map(|s| GradientStop {
                offset: s.offset,
                color: ColorRgba {
                    r: s.rgba[0],
                    g: s.rgba[1],
                    b: s.rgba[2],
                    a: s.rgba[3],
                },
                paint: None,
            })
            .collect();
        build_krilla_gradient_stops(&gs, color_ctx)
    };

    let brush_to_fill = |brush: &ColrBrush| -> Option<Fill> {
        match brush {
            ColrBrush::Solid([r, g, b, a]) => {
                if *a == 0 {
                    return None;
                }
                let paint = PaintColor::Rgba(ColorRgba {
                    r: *r,
                    g: *g,
                    b: *b,
                    a: *a,
                });
                Some(to_krilla_fill(&paint, color_ctx))
            }
            ColrBrush::LinearGradient {
                p0,
                p1,
                stops,
                extend,
            } => {
                if stops.len() < 2 {
                    return None;
                }
                let grad = LinearGradient {
                    x1: p0[0],
                    y1: p0[1],
                    x2: p1[0],
                    y2: p1[1],
                    transform: Transform::identity(),
                    spread_method: to_spread(*extend),
                    stops: to_grad_stops(stops),
                    anti_alias: true,
                };
                Some(Fill {
                    paint: grad.into(),
                    opacity: NormalizedF32::ONE,
                    rule: FillRule::NonZero,
                })
            }
            ColrBrush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                stops,
                extend,
            } => {
                if stops.len() < 2 {
                    return None;
                }
                let grad = RadialGradient {
                    fx: c0[0],
                    fy: c0[1],
                    fr: r0.max(0.0),
                    cx: c1[0],
                    cy: c1[1],
                    cr: r1.max(0.01),
                    transform: Transform::identity(),
                    spread_method: to_spread(*extend),
                    stops: to_grad_stops(stops),
                    anti_alias: true,
                };
                Some(Fill {
                    paint: grad.into(),
                    opacity: NormalizedF32::ONE,
                    rule: FillRule::NonZero,
                })
            }
        }
    };

    // Enter glyph local space with Y pointing upward (`y_pdf = oy - y_glyph`).
    surface.push_transform(&Transform::from_row(1.0, 0.0, 0.0, -1.0, ox, oy));
    let mut transform_depth = 0usize;
    let mut clip_stack: Vec<bool> = Vec::new();

    for cmd in cmds {
        match cmd {
            ColrGlyphCmd::PushTransform([xx, yx, xy, yy, dx, dy]) => {
                if xx.is_finite()
                    && yx.is_finite()
                    && xy.is_finite()
                    && yy.is_finite()
                    && dx.is_finite()
                    && dy.is_finite()
                {
                    surface.push_transform(&Transform::from_row(*xx, *yx, *xy, *yy, *dx, *dy));
                    transform_depth += 1;
                }
            }
            ColrGlyphCmd::PopTransform => {
                if transform_depth > 0 {
                    surface.pop();
                    transform_depth -= 1;
                }
            }
            ColrGlyphCmd::PushClipOutline(outline) => {
                if let Some(path) = build_outline_path(outline) {
                    surface.push_clip_path(&path, &FillRule::NonZero);
                    clip_stack.push(true);
                } else {
                    clip_stack.push(false);
                }
            }
            ColrGlyphCmd::PushClipBox(x_min, y_min, x_max, y_max) => {
                let w = (x_max - x_min).max(0.0);
                let h = (y_max - y_min).max(0.0);
                if let Some(rect) = Rect::from_xywh(*x_min, *y_min, w, h) {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        surface.push_clip_path(&path, &FillRule::NonZero);
                        clip_stack.push(true);
                    } else {
                        clip_stack.push(false);
                    }
                } else {
                    clip_stack.push(false);
                }
            }
            ColrGlyphCmd::PopClip => {
                if let Some(pushed) = clip_stack.pop()
                    && pushed
                {
                    surface.pop();
                }
            }
            ColrGlyphCmd::Fill(brush) => {
                let pad = font_size_pt.max(12.0) * 3.0;
                if let Some(fill) = brush_to_fill(brush)
                    && let Some(rect) = Rect::from_xywh(-pad, -pad, pad * 2.0, pad * 2.0)
                {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        surface.set_fill(Some(fill));
                        surface.set_stroke(None);
                        surface.draw_path(&path);
                    }
                }
            }
            ColrGlyphCmd::FillOutline(outline, brush) => {
                if let Some(fill) = brush_to_fill(brush)
                    && let Some(path) = build_outline_path(outline)
                {
                    surface.set_fill(Some(fill));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
    }

    while let Some(pushed) = clip_stack.pop() {
        if pushed {
            surface.pop();
        }
    }
    for _ in 0..transform_depth {
        surface.pop();
    }
    surface.pop();
}
