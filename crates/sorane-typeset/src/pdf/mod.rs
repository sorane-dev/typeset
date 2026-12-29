// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust PDF backend powered by `krilla` and `krilla-svg`.
//!
//! Supports commercial print boxes (`/MediaBox`, `/BleedBox`, `/TrimBox`), crop and registration
//! marks, `DeviceCMYK` and PDF `Separation` spot colors, clickable link annotations, and
//! `PDF/A-2b` / `PDF/UA-1` conformance validation.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU16, NonZeroU32},
};

mod pdfx4;

use krilla::{
    Document, SerializeSettings,
    action::{Action, LinkAction},
    annotation::{Annotation, LinkAnnotation, Target},
    color::{
        Color, cmyk, rgb,
        separation::{self, SeparationColorant, SeparationSpace},
    },
    configure::{Accessibility, Archival, Configuration, ConfigurationBuilder, PdfVersion},
    destination::{Destination, XyzDestination},
    embed::{AssociationKind, EmbeddedFile, MimeType},
    geom::{PathBuilder, Point, Rect, Size, Transform},
    icc::ICCProfile,
    image::Image,
    metadata::{DateTime, Metadata},
    num::NormalizedF32,
    outline::{Outline, OutlineNode},
    page::PageSettings,
    paint::{Fill, FillRule, LineCap, LineJoin, LinearGradient, SpreadMethod, Stop, Stroke},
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
        DrawItem, FragmentTree, HeaderScope, ImageFormat, OutlineEntry, PageFragment, PathCommand,
        SemanticTag, TableCellTag,
    },
};

/// Margin reserved around the bleed box when crop or registration marks are enabled (`pt`).
const MARKS_PAD_PT: f32 = 18.0;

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
        matches!(self, Self::PdfX4)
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
}

impl PdfMetadata {
    /// Construct empty PDF metadata.
    pub fn new() -> Self {
        Self::default()
    }

    /// Extract fallback PDF metadata from standard HTML `<meta>` tags
    /// (`author`, `description`/`subject`, `keywords`, `generator`, `document-id`/`doc-id`).
    pub fn from_dom(dom: &crate::dom::Dom) -> Self {
        let mut authors = Vec::new();
        for raw in dom.meta_contents("author") {
            for part in raw.split([';', '\n']) {
                let t = part.trim();
                if !t.is_empty() && !authors.iter().any(|a| a == t) {
                    authors.push(t.to_owned());
                }
            }
        }
        let subject = dom
            .meta_content("description")
            .or_else(|| dom.meta_content("subject"));
        let mut keywords = Vec::new();
        for raw in dom.meta_contents("keywords") {
            for part in raw.split([',', ';', '\n']) {
                let t = part.trim();
                if !t.is_empty() && !keywords.iter().any(|k| k == t) {
                    keywords.push(t.to_owned());
                }
            }
        }
        let creator = dom.meta_content("generator");
        let document_id = dom
            .meta_content("document-id")
            .or_else(|| dom.meta_content("doc-id"))
            .or_else(|| dom.meta_content("dcterms.identifier"));
        Self {
            authors,
            subject,
            keywords,
            creator,
            document_id,
            attachments: Vec::new(),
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
}

fn page_trim_offset(page: &PageFragment) -> f32 {
    let bleed = page.bleed_pt.max(0.0);
    let marks_pad = if page.marks.any() { MARKS_PAD_PT } else { 0.0 };
    bleed + marks_pad
}

fn to_krilla_color(c: &PaintColor) -> Color {
    match c {
        PaintColor::Rgba(rgba) => rgb::Color::new(rgba.r, rgba.g, rgba.b).into(),
        PaintColor::Cmyk { c, m, y, k, .. } => cmyk::Color::new(*c, *m, *y, *k).into(),
        PaintColor::Spot {
            name,
            tint,
            fallback,
        } => {
            let space = SeparationSpace::new(
                SeparationColorant::Custom(name.clone()),
                rgb::Color::new(fallback.r, fallback.g, fallback.b).into(),
            );
            separation::Color::new(*tint, space).into()
        }
    }
}

fn to_krilla_fill(c: &PaintColor) -> Fill {
    Fill {
        paint: to_krilla_color(c).into(),
        opacity: NormalizedF32::new(f32::from(c.alpha()) / 255.0).unwrap_or(NormalizedF32::ONE),
        rule: FillRule::NonZero,
    }
}

fn to_krilla_stroke(c: &PaintColor, width_pt: f32) -> Stroke {
    Stroke {
        paint: to_krilla_color(c).into(),
        width: width_pt.max(0.1),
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
            let lvl = NonZeroU16::new(u16::from((*level).clamp(1, 6))).unwrap();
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
        .filter(|g| !skip_notdef || g.glyph_id != 0)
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

#[allow(clippy::too_many_arguments)]
fn draw_print_marks(
    surface: &mut Surface<'_>,
    page_frag: &PageFragment,
    offset: f32,
    bleed: f32,
    trim_w: f32,
    trim_h: f32,
    media_w: f32,
    media_h: f32,
) {
    let mark_color = PaintColor::BLACK;
    let stroke = to_krilla_stroke(&mark_color, 0.35);
    let mut pb = PathBuilder::new();

    if page_frag.marks.crop {
        let gap = bleed + 2.0;
        let len = 12.0_f32;
        let x0 = offset;
        let x1 = offset + trim_w;
        let y0 = offset;
        let y1 = offset + trim_h;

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

    if page_frag.marks.cross {
        let r = 3.0_f32;
        let arm = 5.0_f32;
        let centers = [
            (media_w * 0.5, MARKS_PAD_PT * 0.5),
            (media_w * 0.5, media_h - MARKS_PAD_PT * 0.5),
            (MARKS_PAD_PT * 0.5, media_h * 0.5),
            (media_w - MARKS_PAD_PT * 0.5, media_h * 0.5),
        ];
        for (cx, cy) in centers {
            push_circle_path(&mut pb, cx, cy, r);
            pb.move_to(cx - arm, cy);
            pb.line_to(cx + arm, cy);
            pb.move_to(cx, cy - arm);
            pb.line_to(cx, cy + arm);
        }
    }

    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(stroke));
        surface.draw_path(&path);
    }
}

fn build_configuration(standard: PdfStandard) -> Result<Configuration, TypesetError> {
    let builder = match standard {
        PdfStandard::Default => return Ok(Configuration::default()),
        PdfStandard::PdfA2b => ConfigurationBuilder::new().with_archival_validator(Archival::A2_B),
        PdfStandard::PdfA3b => ConfigurationBuilder::new().with_archival_validator(Archival::A3_B),
        PdfStandard::PdfA4 => ConfigurationBuilder::new().with_archival_validator(Archival::A4),
        PdfStandard::PdfX4 => ConfigurationBuilder::new().with_version(PdfVersion::Pdf16),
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
        .map(|v| (v.tag, (v.value * 65536.0).round() as i32))
        .collect();
    let cache_key = (font_id, key_coords);
    if let Some(cached) = var_font_cache.get(&cache_key) {
        return Some(cached.clone());
    }
    let face = fonts.faces().get(font_id)?;
    let krilla_coords: Vec<(FontTag, f32)> = variations
        .iter()
        .map(|v| (FontTag::new(&v.tag), v.value))
        .collect();
    let inst = Font::new_variable(
        face.data.as_ref().clone().into(),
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
    render_pdf_with_metadata(tree, fonts, options, &PdfMetadata::default())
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
    if fonts.is_empty() {
        return Err(TypesetError::NoFontsLoaded);
    }

    let is_validated = options.standard.is_validated();
    let is_ua1 = options.standard.is_ua1();
    let is_pdfx4 = options.standard.is_pdfx4();
    if is_pdfx4 && options.cmyk_profile.is_none() {
        return Err(TypesetError::PdfEncode(
            "PdfStandard::PdfX4 requires a 4-channel CMYK ICC profile in PdfOptions::cmyk_profile"
                .to_owned(),
        ));
    }
    let effective_tagged = options.tagged || is_ua1;
    let configuration = build_configuration(options.standard)?;
    let cmyk_profile = match options.cmyk_profile {
        Some(ref bytes) => Some(
            ICCProfile::<4>::new(bytes)
                .ok_or_else(|| TypesetError::PdfEncode("invalid CMYK ICC profile".to_owned()))?,
        ),
        None => None,
    };

    let settings = SerializeSettings {
        enable_tagging: effective_tagged,
        compress_content_streams: true,
        no_device_cs: is_pdfx4,
        xmp_metadata: is_validated,
        cmyk_profile,
        configuration,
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
    if is_validated {
        // Fixed deterministic date (zero wall-clock dependency) required by PDF/A and PDF/X.
        meta = meta.creation_date(DateTime::new(2026).month(1).day(1));
    }
    doc.set_metadata(meta);

    let deterministic_mod_date = DateTime::new(2026).month(1).day(1);
    for att in &metadata.attachments {
        let name = att.name.trim();
        if name.is_empty() {
            return Err(TypesetError::PdfEncode(
                "embedded PDF attachment name must not be empty".to_owned(),
            ));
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
    let mut seen_fonts: Vec<(&[u8], u32, Font)> = Vec::new();
    for f in fonts.faces() {
        let data_slice = f.data.as_slice();
        if let Some((_, _, existing)) = seen_fonts
            .iter()
            .find(|(bytes, idx, _)| *idx == f.face_index && *bytes == data_slice)
        {
            krilla_fonts.push(existing.clone());
            continue;
        }
        let Some(font) = Font::new(f.data.as_ref().clone().into(), f.face_index) else {
            return Err(TypesetError::FontLoad(
                "failed to register one or more font faces with krilla".to_owned(),
            ));
        };
        seen_fonts.push((data_slice, f.face_index, font.clone()));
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

    let page_offsets: Vec<f32> = tree.pages.iter().map(page_trim_offset).collect();
    let mut tag_tree = TagTree::new();
    let mut doc_group = TagGroup::new(Tag::Part);
    let mut table_tags: Option<TaggedTable> = None;
    let mut table_footer_rows: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut list_tags: Option<TaggedList> = None;
    let mut max_heading_level: u8 = 0;
    let mut active_heading: Option<(u8, u8)> = None;

    for (page_idx, page_frag) in tree.pages.iter().enumerate() {
        let trim_w = page_frag.size.width_pt;
        let trim_h = page_frag.size.height_pt;
        let bleed = page_frag.bleed_pt.max(0.0);
        let has_marks = page_frag.marks.any();
        let offset = page_offsets[page_idx];
        let media_w = trim_w + 2.0 * offset;
        let media_h = trim_h + 2.0 * offset;

        let Some(mut page_settings) = PageSettings::from_wh(media_w, media_h) else {
            return Err(TypesetError::PdfEncode(format!(
                "invalid PDF page dimensions ({media_w}x{media_h} pt) on page {}",
                page_idx + 1
            )));
        };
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
        let mut clip_stack: Vec<bool> = Vec::new();

        if offset > 0.0 {
            surface.push_transform(&Transform::from_translate(offset, offset));
        }

        for tagged in &page_frag.items {
            // Handle graphics-state clipping outside Tagged PDF marked-content sequences so
            // `q`/`Q` never cross `BDC`/`EMC` boundaries.
            match &tagged.item {
                DrawItem::ClipPush { rect, radius_pt } => {
                    let mut pushed = false;
                    if rect.w > 0.0 && rect.h > 0.0 {
                        let mut pb = PathBuilder::new();
                        push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                        if let Some(path) = pb.finish() {
                            surface.push_clip_path(&path, &FillRule::NonZero);
                            pushed = true;
                        }
                    }
                    clip_stack.push(pushed);
                    continue;
                }
                DrawItem::ClipPop => {
                    if clip_stack.pop() == Some(true) {
                        surface.pop();
                    }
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

            match &tagged.item {
                DrawItem::Rect { rect, fill, stroke } => {
                    // `krilla::surface::Surface::draw_path` falls back to a solid black fill
                    // when both `fill` and `stroke` are `None`. Skip unpainted rectangles.
                    if rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()) {
                        let mut pb = PathBuilder::new();
                        if let Some(r) = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
                            pb.push_rect(r);
                            if let Some(path) = pb.finish() {
                                surface.set_fill(fill.as_ref().map(to_krilla_fill));
                                surface.set_stroke(
                                    stroke.as_ref().map(|(c, w)| to_krilla_stroke(c, *w)),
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
                            surface.set_fill(fill.as_ref().map(to_krilla_fill));
                            surface
                                .set_stroke(stroke.as_ref().map(|(c, w)| to_krilla_stroke(c, *w)));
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
                            surface.set_stroke(Some(to_krilla_stroke(color, *width_pt)));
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
                            surface.set_fill(fill.as_ref().map(to_krilla_fill));
                            surface.set_stroke(stroke.as_ref().map(|(c, w)| {
                                let mut s = to_krilla_stroke(c, *w);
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
                    advance_pt,
                    rotation_deg,
                    href,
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
                            &krilla_fonts,
                            &mut var_font_cache,
                        )
                        && !glyphs.is_empty()
                    {
                        let kg = build_krilla_glyphs(glyphs, text, *font_size_pt, is_validated);
                        if !kg.is_empty() {
                            surface.set_fill(Some(to_krilla_fill(color)));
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
                    }

                    if options.enable_links
                        && let Some(url) = href.as_deref()
                    {
                        let has_ctl = url.bytes().any(|b| b < 0x20 || b == 0x7f);
                        let target = if has_ctl {
                            None
                        } else if let Some(frag) = url.strip_prefix('#') {
                            tree.anchors.get(frag).map(|anchor| {
                                let tgt_off =
                                    page_offsets.get(anchor.page_index).copied().unwrap_or(0.0);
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
                            let link_rect = if rotation_deg.abs() > 0.01 {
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
                }
                #[cfg(feature = "svg")]
                DrawItem::Svg { rect, svg_bytes } => {
                    let normalized = crate::svg_compat::preprocess_svg_foreign_objects(svg_bytes);
                    let opts = crate::font::hardened_usvg_options(usvg_fontdb.clone());
                    if let Ok(svg_tree) = usvg::Tree::from_data(&normalized, &opts)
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
                            let krilla_stops: Vec<Stop> = stops
                                .iter()
                                .map(|s| Stop {
                                    offset: NormalizedF32::new(s.offset.clamp(0.0, 1.0))
                                        .unwrap_or(NormalizedF32::ZERO),
                                    color: rgb::Color::new(s.color.r, s.color.g, s.color.b).into(),
                                    opacity: NormalizedF32::new(f32::from(s.color.a) / 255.0)
                                        .unwrap_or(NormalizedF32::ONE),
                                })
                                .collect();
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
                DrawItem::ClipPush { .. } | DrawItem::ClipPop => {}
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
                                            max_heading_level.saturating_add(1).min(6);
                                        let c = raw.min(allowed_max);
                                        if c > max_heading_level {
                                            max_heading_level = c;
                                        }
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

        while let Some(pushed) = clip_stack.pop() {
            if pushed {
                surface.pop();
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
            draw_print_marks(
                &mut surface,
                page_frag,
                offset,
                bleed,
                trim_w,
                trim_h,
                media_w,
                media_h,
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
        let outline = build_hierarchical_outline(&tree.outlines, &page_offsets);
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
        return pdfx4::append_pdfx4_output_intent(bytes, icc_bytes, intent_name, title);
    }

    Ok(bytes)
}

fn build_hierarchical_outline(entries: &[OutlineEntry], page_offsets: &[f32]) -> Outline {
    let mut outline = Outline::new();
    let mut stack: Vec<(u8, OutlineNode)> = Vec::new();

    for entry in entries {
        let off = page_offsets.get(entry.page_index).copied().unwrap_or(0.0);
        let dest = XyzDestination::new(entry.page_index, Point::from_xy(off, entry.y_pt + off));
        let node = OutlineNode::new(entry.title.clone(), dest).with_open(entry.level <= 1);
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
