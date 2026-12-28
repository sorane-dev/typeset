// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust PDF backend powered by `krilla` and `krilla-svg`.
//!
//! Supports commercial print boxes (`/MediaBox`, `/BleedBox`, `/TrimBox`), crop and registration
//! marks, `DeviceCMYK` and PDF `Separation` spot colors, clickable link annotations, and
//! `PDF/A-2b` / `PDF/UA-1` conformance validation.

use std::{
    collections::BTreeMap,
    num::{NonZeroU16, NonZeroU32},
};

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
    geom::{PathBuilder, Point, Rect, Size, Transform},
    icc::ICCProfile,
    image::Image,
    metadata::{DateTime, Metadata},
    num::NormalizedF32,
    outline::{Outline, OutlineNode},
    page::PageSettings,
    paint::{Fill, FillRule, LineCap, LineJoin, Stroke},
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
    /// ISO 19005-4 PDF/A-4 archival conformance (PDF 2.0).
    PdfA4,
    /// ISO 15930-7 PDF/X-4 commercial prepress conformance with CMYK `GTS_PDFX` OutputIntent.
    PdfX4,
    /// ISO 14289-1 PDF/UA-1 universal accessibility conformance.
    PdfUa1,
    /// Dual PDF/A-2b + PDF/UA-1 archival and accessible PDF conformance.
    PdfA2bUa1,
}

impl PdfStandard {
    fn is_validated(self) -> bool {
        !matches!(self, Self::Default)
    }

    fn is_ua1(self) -> bool {
        matches!(self, Self::PdfUa1 | Self::PdfA2bUa1)
    }

    fn is_pdfx4(self) -> bool {
        matches!(self, Self::PdfX4)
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

struct TaggedTable {
    id: usize,
    rows: BTreeMap<usize, BTreeMap<usize, TagGroup>>,
}

impl TaggedTable {
    fn new(id: usize) -> Self {
        Self {
            id,
            rows: BTreeMap::new(),
        }
    }

    fn push(&mut self, cell: &TableCellTag, content: Identifier, lang: Option<&str>) {
        let cell_group = self
            .rows
            .entry(cell.row)
            .or_default()
            .entry(cell.column)
            .or_insert_with(|| table_cell_group(cell));
        wrap_ident_with_lang(content, lang, cell_group);
    }

    fn finish(self) -> TagGroup {
        let mut table = TagGroup::new(Tag::Table);
        for cells in self.rows.into_values() {
            let mut row = TagGroup::new(Tag::TR);
            for cell in cells.into_values() {
                row.push(cell);
            }
            table.push(row);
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
        PdfStandard::PdfA4 => ConfigurationBuilder::new().with_archival_validator(Archival::A4),
        PdfStandard::PdfX4 => ConfigurationBuilder::new().with_version(PdfVersion::Pdf16),
        PdfStandard::PdfUa1 => {
            ConfigurationBuilder::new().with_accessibility_validator(Accessibility::UA1)
        }
        PdfStandard::PdfA2bUa1 => ConfigurationBuilder::new()
            .with_archival_validator(Archival::A2_B)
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
    if is_validated {
        // Fixed deterministic date (zero wall-clock dependency) required by PDF/A and PDF/X.
        meta = meta.creation_date(DateTime::new(2026).month(1).day(1));
    }
    doc.set_metadata(meta);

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

        if offset > 0.0 {
            surface.push_transform(&Transform::from_translate(offset, offset));
        }

        for tagged in &page_frag.items {
            let is_artifact = matches!(
                tagged.tag,
                SemanticTag::Artifact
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
                    if rect.w > 0.0 && rect.h > 0.0 {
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
                    if rect.w > 0.0 && rect.h > 0.0 {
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
            }

            if effective_tagged {
                surface.end_tagged();
                if !is_artifact && let Some(ident) = ident {
                    let lang_override = run_lang_override(&tagged.item, effective_lang.as_deref());
                    let cell = match &tagged.tag {
                        SemanticTag::StructuredTableCell(cell) => Some(cell),
                        _ => None,
                    };
                    let is_list_tag = matches!(
                        tagged.tag,
                        SemanticTag::ListLabel | SemanticTag::ListBody | SemanticTag::ListItem
                    );
                    if let Some(table) = &table_tags
                        && cell.is_none_or(|cell| cell.table != table.id)
                        && let Some(table) = table_tags.take()
                    {
                        doc_group.push(table.finish());
                    }
                    if !is_list_tag && let Some(list) = list_tags.take() {
                        doc_group.push(list.finish());
                    }
                    if let Some(cell) = cell {
                        table_tags
                            .get_or_insert_with(|| TaggedTable::new(cell.table))
                            .push(cell, ident, lang_override);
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
            doc_group.push(table.finish());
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
        return append_pdfx4_output_intent(bytes, icc_bytes, intent_name, title);
    }

    Ok(bytes)
}

fn escape_pdf_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if c.is_ascii_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\{:03o}", c as u8);
            }
            _ => out.push('?'),
        }
    }
    out
}

fn find_bytes_rpos(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn parse_pdf_usize_after(slice: &[u8], key: &[u8]) -> Option<usize> {
    let pos = slice
        .windows(key.len())
        .position(|w| w == key)
        .map(|p| p + key.len())?;
    let rest = &slice[pos..];
    let start = rest.iter().position(|b| !b.is_ascii_whitespace())?;
    let digits = &rest[start..];
    let end = digits
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

fn extract_balanced_dict(data: &[u8], start_search: usize) -> Option<&[u8]> {
    let open = data[start_search..]
        .windows(2)
        .position(|w| w == b"<<")
        .map(|p| start_search + p)?;
    let mut i = open + 2;
    let mut depth = 1usize;
    let mut in_string = 0usize;
    let mut escaped = false;
    while i < data.len() {
        let b = data[i];
        if in_string > 0 {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'(' {
                in_string += 1;
            } else if b == b')' {
                in_string -= 1;
            }
            i += 1;
            continue;
        }
        if b == b'(' {
            in_string = 1;
            i += 1;
            continue;
        }
        if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
            depth += 1;
            i += 2;
            continue;
        }
        if i + 1 < data.len() && data[i] == b'>' && data[i + 1] == b'>' {
            depth -= 1;
            if depth == 0 {
                return Some(&data[open + 2..i]);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Look up an indirect object's byte offset from a classic ASCII `xref` table at `xref_offset`.
fn lookup_xref_obj_offset(pdf: &[u8], xref_offset: usize, target_obj: usize) -> Option<usize> {
    let tail = pdf.get(xref_offset..)?;
    let text = std::str::from_utf8(tail).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "xref" {
        return None;
    }
    while let Some(header) = lines.next() {
        let h = header.trim();
        if h.is_empty() {
            continue;
        }
        if h.starts_with("trailer") {
            break;
        }
        let mut parts = h.split_ascii_whitespace();
        let first_obj: usize = parts.next()?.parse().ok()?;
        let count: usize = parts.next()?.parse().ok()?;
        for i in 0..count {
            let entry = lines.next()?;
            if first_obj + i == target_obj {
                let mut eparts = entry.split_ascii_whitespace();
                let offset: usize = eparts.next()?.parse().ok()?;
                let _gen = eparts.next()?;
                let status = eparts.next()?;
                if status == "n" {
                    return Some(offset);
                }
                return None;
            }
        }
    }
    None
}

fn find_indirect_obj_dict(pdf: &[u8], xref_offset: usize, obj_num: usize) -> Option<&[u8]> {
    let needle = format!("{obj_num} 0 obj");
    let nb = needle.as_bytes();
    if let Some(off) = lookup_xref_obj_offset(pdf, xref_offset, obj_num)
        && pdf.get(off..off + nb.len()) == Some(nb)
    {
        return extract_balanced_dict(pdf, off + nb.len());
    }
    let mut search = 0usize;
    while search + nb.len() <= pdf.len() {
        let rel = pdf[search..].windows(nb.len()).position(|w| w == nb)?;
        let pos = search + rel;
        let valid_before = pos == 0 || matches!(pdf[pos - 1], b'\n' | b'\r');
        let after_idx = pos + nb.len();
        let valid_after = after_idx < pdf.len()
            && (pdf[after_idx].is_ascii_whitespace() || pdf[after_idx] == b'<');
        if valid_before && valid_after {
            return extract_balanced_dict(pdf, after_idx);
        }
        search = pos + 1;
    }
    None
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c == '\t' || c == '\n' || c == '\r' || (c >= ' ' && c != '\u{7f}') => out.push(c),
            _ => {}
        }
    }
    out
}

/// Derive a deterministic 16-byte digest from `data` and `seed` (zero wall-clock / RNG).
fn deterministic_id_bytes(data: &[u8], seed: u64) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ seed;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15 ^ seed.rotate_left(17);
    for (idx, &b) in data.iter().enumerate() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_add(idx as u64);
        h2 = h2.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h2 ^= h2 >> 33;
    }
    h1 ^= h2 >> 17;
    h2 ^= h1.rotate_left(29);
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&h1.to_be_bytes());
    out[8..].copy_from_slice(&h2.to_be_bytes());
    out
}

fn hex_encode_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn format_uuid_lower(bytes: [u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(36);
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_pdf_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn skip_pdf_ws(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_pdf_literal_string(data: &[u8], mut i: usize) -> usize {
    if i >= data.len() || data[i] != b'(' {
        return i;
    }
    i += 1;
    let mut depth = 1usize;
    let mut escaped = false;
    while i < data.len() && depth > 0 {
        let b = data[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
        }
        i += 1;
    }
    i
}

fn skip_pdf_value(data: &[u8], mut i: usize) -> usize {
    i = skip_pdf_ws(data, i);
    if i >= data.len() {
        return i;
    }
    match data[i] {
        b'(' => skip_pdf_literal_string(data, i),
        b'<' if i + 1 < data.len() && data[i + 1] == b'<' => {
            i += 2;
            let mut depth = 1usize;
            while i < data.len() && depth > 0 {
                if data[i] == b'(' {
                    i = skip_pdf_literal_string(data, i);
                } else if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < data.len() && data[i] == b'>' && data[i + 1] == b'>' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            i
        }
        b'<' => {
            i += 1;
            while i < data.len() && data[i] != b'>' {
                i += 1;
            }
            (i + 1).min(data.len())
        }
        b'[' => {
            i += 1;
            let mut depth = 1usize;
            while i < data.len() && depth > 0 {
                match data[i] {
                    b'(' => i = skip_pdf_literal_string(data, i),
                    b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b']' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            i
        }
        b'/' => {
            i += 1;
            while i < data.len() && !is_pdf_delim_or_ws(data[i]) {
                i += 1;
            }
            i
        }
        _ => {
            let start = i;
            while i < data.len() && !is_pdf_delim_or_ws(data[i]) {
                i += 1;
            }
            // Handle indirect object reference: `<obj> <gen> R`.
            if data[start..i].iter().all(|b| b.is_ascii_digit()) && i > start {
                let g_start = skip_pdf_ws(data, i);
                let mut g_end = g_start;
                while g_end < data.len() && data[g_end].is_ascii_digit() {
                    g_end += 1;
                }
                if g_end > g_start {
                    let r_start = skip_pdf_ws(data, g_end);
                    if r_start < data.len()
                        && data[r_start] == b'R'
                        && (r_start + 1 == data.len() || is_pdf_delim_or_ws(data[r_start + 1]))
                    {
                        return r_start + 1;
                    }
                }
            }
            i
        }
    }
}

/// Remove top-level occurrences of `key` (e.g. `b"/Metadata"`) and their values from a PDF
/// dictionary body so incremental updates never emit duplicate keys.
fn strip_pdf_dict_entry(dict_body: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(dict_body.len());
    let mut i = 0usize;
    while i < dict_body.len() {
        i = skip_pdf_ws(dict_body, i);
        if i >= dict_body.len() {
            break;
        }
        if dict_body[i] != b'/' {
            let next = skip_pdf_value(dict_body, i);
            let end = if next > i { next } else { i + 1 };
            out.extend_from_slice(&dict_body[i..end]);
            out.push(b' ');
            i = end;
            continue;
        }
        let k_start = i;
        let k_end = skip_pdf_value(dict_body, k_start);
        let v_end = skip_pdf_value(dict_body, k_end);
        if &dict_body[k_start..k_end] == key {
            i = v_end;
            continue;
        }
        out.extend_from_slice(&dict_body[k_start..v_end]);
        out.push(b' ');
        i = v_end;
    }
    while out.last().is_some_and(u8::is_ascii_whitespace) {
        out.pop();
    }
    out
}

fn build_pdfx4_xmp_metadata(title: &str, doc_uuid: &str, instance_uuid: &str) -> String {
    let escaped_title = escape_xml_text(title);
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/"
        xmlns:pdf="http://ns.adobe.com/pdf/1.3/"
        xmlns:pdfxid="http://www.npes.org/pdfx/ns/id/"
        xmlns:xmp="http://ns.adobe.com/xap/1.0/"
        xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/">
      <pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>
      <pdf:Producer>sorane-typeset</pdf:Producer>
      <pdf:Trapped>False</pdf:Trapped>
      <xmp:CreatorTool>sorane-typeset</xmp:CreatorTool>
      <xmp:CreateDate>2026-01-01T00:00:00Z</xmp:CreateDate>
      <xmp:ModifyDate>2026-01-01T00:00:00Z</xmp:ModifyDate>
      <dc:title>
        <rdf:Alt>
          <rdf:li xml:lang="x-default">{escaped_title}</rdf:li>
        </rdf:Alt>
      </dc:title>
      <xmpMM:DocumentID>uuid:{doc_uuid}</xmpMM:DocumentID>
      <xmpMM:InstanceID>uuid:{instance_uuid}</xmpMM:InstanceID>
      <xmpMM:VersionID>1</xmpMM:VersionID>
      <xmpMM:RenditionClass>default</xmpMM:RenditionClass>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="r"?>"#
    )
}

/// Append a standards-compliant PDF §7.5.6 incremental update embedding a CMYK `GTS_PDFX`
/// `/OutputIntent` with `/DestOutputProfile`, PDF/X-4 XMP metadata stream, `/GTS_PDFXVersion`,
/// `/Trapped /False`, `/ModDate`, and deterministic trailer `/ID`.
fn append_pdfx4_output_intent(
    mut pdf: Vec<u8>,
    icc_bytes: &[u8],
    intent_name: &str,
    title: &str,
) -> Result<Vec<u8>, TypesetError> {
    let startxref_pos = find_bytes_rpos(&pdf, b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("missing startxref in base PDF".to_owned()))?;
    let prev_xref = parse_pdf_usize_after(&pdf[startxref_pos..], b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("malformed startxref offset".to_owned()))?;
    let trailer_pos = find_bytes_rpos(&pdf[..startxref_pos], b"trailer")
        .ok_or_else(|| TypesetError::PdfEncode("missing trailer in base PDF".to_owned()))?;
    let trailer_dict = extract_balanced_dict(&pdf, trailer_pos)
        .ok_or_else(|| TypesetError::PdfEncode("malformed trailer dictionary".to_owned()))?
        .to_vec();

    let orig_size = parse_pdf_usize_after(&trailer_dict, b"/Size")
        .ok_or_else(|| TypesetError::PdfEncode("missing /Size in PDF trailer".to_owned()))?;
    let root_obj = parse_pdf_usize_after(&trailer_dict, b"/Root")
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root in PDF trailer".to_owned()))?;
    let existing_info_obj = parse_pdf_usize_after(&trailer_dict, b"/Info");

    // Preserve optional `/ID [...]` array from the original trailer, or derive deterministically.
    let id_clause: Vec<u8> = trailer_dict
        .windows(3)
        .position(|w| w == b"/ID")
        .and_then(|pos| {
            let rest = &trailer_dict[pos..];
            let open = rest.iter().position(|&b| b == b'[')?;
            let close = rest[open..].iter().position(|&b| b == b']')?;
            Some(rest[..=open + close].to_vec())
        })
        .unwrap_or_else(|| {
            let hex = hex_encode_upper(&deterministic_id_bytes(&pdf, 0x5044_4658_3449_4431));
            format!("/ID [<{hex}> <{hex}>]").into_bytes()
        });

    let raw_root_body = find_indirect_obj_dict(&pdf, prev_xref, root_obj)
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root catalog object".to_owned()))?;
    let root_no_oi = strip_pdf_dict_entry(raw_root_body, b"/OutputIntents");
    let root_dict_body = strip_pdf_dict_entry(&root_no_oi, b"/Metadata");

    let existing_info_body = existing_info_obj
        .and_then(|num| find_indirect_obj_dict(&pdf, prev_xref, num))
        .map(|s| {
            let a = strip_pdf_dict_entry(s, b"/GTS_PDFXVersion");
            let b = strip_pdf_dict_entry(&a, b"/Trapped");
            strip_pdf_dict_entry(&b, b"/ModDate")
        });

    let doc_uuid = format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5044_4f43_4944));
    let instance_uuid = format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5049_4e53_5431));
    let xmp_xml = build_pdfx4_xmp_metadata(title, &doc_uuid, &instance_uuid);

    let icc_obj = orig_size;
    let oi_obj = orig_size + 1;
    let meta_obj = orig_size + 2;
    let (info_obj, new_size) = match existing_info_obj {
        Some(num) => (num, orig_size + 3),
        None => (orig_size + 3, orig_size + 4),
    };

    if !pdf.ends_with(b"\n") {
        pdf.push(b'\n');
    }

    let mut offsets: Vec<(usize, usize)> = Vec::new();
    let escaped_intent = escape_pdf_literal(intent_name);

    // 1. Embedded 4-channel CMYK ICC profile stream (`/DestOutputProfile`).
    offsets.push((icc_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{icc_obj} 0 obj\n<< /N 4 /Length {} >>\nstream\n",
            icc_bytes.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(icc_bytes);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    // 2. PDF/X-4 `/OutputIntent` dictionary (`/S /GTS_PDFX`).
    offsets.push((oi_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{oi_obj} 0 obj\n<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier ({escaped_intent}) /OutputCondition ({escaped_intent}) /RegistryName (http://www.color.org) /Info ({escaped_intent}) /DestOutputProfile {icc_obj} 0 R >>\nendobj\n"
        )
        .as_bytes(),
    );

    // 3. Uncompressed XMP metadata stream carrying `pdfxid:GTS_PDFXVersion`, `pdf:Trapped`, and IDs.
    offsets.push((meta_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{meta_obj} 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp_xml.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(xmp_xml.as_bytes());
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    // 4. Updated `/Info` dictionary carrying `/ModDate`, `/GTS_PDFXVersion (PDF/X-4)`, and `/Trapped /False`.
    offsets.push((info_obj, pdf.len()));
    pdf.extend_from_slice(format!("{info_obj} 0 obj\n<< ").as_bytes());
    if let Some(ref body) = existing_info_body {
        if !body.is_empty() {
            pdf.extend_from_slice(body);
            pdf.push(b' ');
        }
    } else {
        pdf.extend_from_slice(b"/Producer (sorane-typeset) ");
    }
    pdf.extend_from_slice(
        b"/ModDate (D:20260101000000Z) /GTS_PDFXVersion (PDF/X-4) /Trapped /False >>\nendobj\n",
    );

    // 5. Updated `/Catalog` object referencing `/Metadata` and `/OutputIntents`.
    offsets.push((root_obj, pdf.len()));
    pdf.extend_from_slice(format!("{root_obj} 0 obj\n<< ").as_bytes());
    pdf.extend_from_slice(&root_dict_body);
    pdf.extend_from_slice(
        format!(" /Metadata {meta_obj} 0 R /OutputIntents [{oi_obj} 0 R] >>\nendobj\n").as_bytes(),
    );

    // 6. Incremental `xref` table (sorted by object number) + trailer.
    offsets.sort_by_key(|&(num, _)| num);
    let new_xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n");
    for (obj_num, off) in offsets {
        pdf.extend_from_slice(format!("{obj_num} 1\n{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {new_size} /Root {root_obj} 0 R /Info {info_obj} 0 R /Prev {prev_xref} "
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&id_clause);
    pdf.extend_from_slice(format!(" >>\nstartxref\n{new_xref_offset}\n%%EOF\n").as_bytes());
    Ok(pdf)
}

fn build_hierarchical_outline(entries: &[OutlineEntry], page_offsets: &[f32]) -> Outline {
    let mut outline = Outline::new();
    let mut stack: Vec<(u8, OutlineNode)> = Vec::new();

    for entry in entries {
        let off = page_offsets.get(entry.page_index).copied().unwrap_or(0.0);
        let dest = XyzDestination::new(entry.page_index, Point::from_xy(off, entry.y_pt + off));
        let node = OutlineNode::new(entry.title.clone(), dest).with_open(entry.level <= 1);
        while let Some(&(top_level, _)) = stack.last() {
            if top_level >= entry.level {
                let (_, finished) = stack.pop().unwrap();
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
