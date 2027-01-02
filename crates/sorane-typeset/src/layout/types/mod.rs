// SPDX-License-Identifier: MIT OR Apache-2.0

//! Public layout intermediate representation types and shared pagination helpers.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    box_tree::{BoxId, BoxKind, LogicalBoxTree, ReplacedKind},
    counter_style::CounterStyleRegistry,
    css::values::{ContentItem, ContentValue, LengthPercentage, PageSize, parse_length_percentage},
    font::{FontId, FontVariation, ShapedGlyph},
    inline::{ColorRgba, InlineSpan, PaintColor, ShapedLine, parse_css_paint_color},
    math::{MathBox, MathPathCmd, MathPrimitive},
    style::{ComputedStyle, FootnoteDisplay, FootnotePolicy, MarkStyle, PageMarks, PhysicalEdges},
};

mod backgrounds;
mod decorated_run;
mod effects;
mod media;

pub(in crate::layout) use crate::util::find_matching_paren_at as find_matching_paren;
pub(in crate::layout) use backgrounds::*;
pub(in crate::layout) use decorated_run::*;
pub(in crate::layout) use effects::*;
pub(in crate::layout) use media::*;
pub(crate) use media::{DecodedImageData, decode_image_data_uri};

/// Axis-aligned rectangle in PDF points (`pt`) with top-left origin `(x, y)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct RectPt {
    /// Left edge (`pt`).
    pub x: f32,
    /// Top edge (`pt`).
    pub y: f32,
    /// Width (`pt`).
    pub w: f32,
    /// Height (`pt`).
    pub h: f32,
}

/// Vector path command used by [`DrawItem::Path`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum PathCommand {
    /// Move the current point without drawing.
    MoveTo {
        /// X coordinate (`pt`).
        x: f32,
        /// Y coordinate (`pt`).
        y: f32,
    },
    /// Draw a straight segment to `(x, y)`.
    LineTo {
        /// End X coordinate (`pt`).
        x: f32,
        /// End Y coordinate (`pt`).
        y: f32,
    },
    /// Draw a cubic Bezier segment.
    CubicTo {
        /// First control point X (`pt`).
        cx1: f32,
        /// First control point Y (`pt`).
        cy1: f32,
        /// Second control point X (`pt`).
        cx2: f32,
        /// Second control point Y (`pt`).
        cy2: f32,
        /// End X coordinate (`pt`).
        x: f32,
        /// End Y coordinate (`pt`).
        y: f32,
    },
    /// Close the current subpath.
    Close,
}

pub use crate::util::image_probe::ImageFormat;

/// The axis covered by a semantic table header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum HeaderScope {
    /// Applies to cells in its column or column group.
    Column,
    /// Applies to cells in its row or row group.
    Row,
}

/// Position and span of a laid-out cell in its logical table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TableCellTag {
    /// Identity of the layout table.
    pub table: usize,
    /// Logical row across all table sections.
    pub row: usize,
    /// Logical column where the cell starts.
    pub column: usize,
    /// Number of columns occupied.
    pub colspan: usize,
    /// Number of rows occupied.
    pub rowspan: usize,
    /// Whether this is a header cell.
    pub header: bool,
    /// Header association from HTML scope or table position.
    pub header_scope: HeaderScope,
    /// Whether this is a visual repetition of the original header.
    pub repeated: bool,
}

/// Semantic structure tag attached to a [`DrawItem`] for Tagged PDF export.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum SemanticTag {
    /// Root document container.
    Document,
    /// Heading level `1..=6`.
    Heading(u8),
    /// Paragraph block.
    Paragraph,
    /// List container.
    List,
    /// List item.
    ListItem,
    /// List item marker / bullet / counter label (`Lbl` in PDF/UA-1).
    ListLabel,
    /// List item body content (`LBody` in PDF/UA-1).
    ListBody,
    /// Block quote.
    BlockQuote,
    /// Code block.
    Code,
    /// Mathematical formula (`Formula` in PDF/UA-1) with optional alternate text.
    Formula {
        /// Alternative text representation of the formula.
        alt: String,
    },
    /// Table container.
    Table,
    /// Table row.
    TableRow,
    /// Table header cell (`th`).
    TableHeaderCell,
    /// Table data cell (`td`).
    TableDataCell,
    /// A cell belonging to a structured table and row.
    StructuredTableCell(TableCellTag),
    /// Table caption (`<caption>`) associated with a logical table (`Caption` in PDF/UA-1).
    TableCaption {
        /// Identity of the logical layout table.
        table: usize,
    },
    /// Decorative background artifact of a non-repeated `<tfoot>` row cell, used by the PDF backend
    /// to group footer rows into `TFoot` without altering [`TableCellTag`].
    TableFooterBackground {
        /// Identity of the logical layout table.
        table: usize,
        /// Logical row index in the table.
        row: usize,
    },
    /// Figure / diagram / image with optional alternate text.
    Figure {
        /// Alternative text description.
        alt: String,
    },
    /// Footnote content rendered in the `@footnote` area.
    Footnote,
    /// Generic section container.
    Section,
    /// Decorative or pagination artifact (running headers/footers, rules, watermarks).
    Artifact,
}

/// Low-level drawing primitive emitted by the paginator onto a [`PageFragment`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum DrawItem {
    /// Filled and/or stroked axis-aligned rectangle.
    Rect {
        /// Rectangle bounds in points (`pt`).
        rect: RectPt,
        /// Optional fill color.
        fill: Option<PaintColor>,
        /// Optional `(color, width_pt)` stroke.
        stroke: Option<(PaintColor, f32)>,
    },
    /// Filled and/or stroked axis-aligned rectangle with uniform rounded corners.
    RoundedRect {
        /// Rectangle bounds in points (`pt`).
        rect: RectPt,
        /// Corner radius in points (`pt`), clamped to `min(w, h) / 2`.
        radius_pt: f32,
        /// Optional fill color.
        fill: Option<PaintColor>,
        /// Optional `(color, width_pt)` stroke.
        stroke: Option<(PaintColor, f32)>,
    },
    /// Stroked straight line segment.
    Line {
        /// Start X (`pt`).
        x1: f32,
        /// Start Y (`pt`).
        y1: f32,
        /// End X (`pt`).
        x2: f32,
        /// End Y (`pt`).
        y2: f32,
        /// Stroke color.
        color: PaintColor,
        /// Stroke width (`pt`).
        width_pt: f32,
    },
    /// Filled and/or stroked vector path (used for math radicals and stretchy delimiters).
    Path {
        /// Ordered vector path commands in page coordinates (`pt`).
        commands: Vec<PathCommand>,
        /// Optional fill color.
        fill: Option<PaintColor>,
        /// Optional `(color, width_pt)` stroke.
        stroke: Option<(PaintColor, f32)>,
    },
    /// Positioned font-homogeneous shaped text run.
    TextRun {
        /// Left origin X (`pt`).
        x: f32,
        /// Baseline Y (`pt`, measured downward from top edge of page).
        baseline_y: f32,
        /// Font face identifier inside [`crate::font::FontBundle`].
        font_id: FontId,
        /// Font size (`pt`).
        font_size_pt: f32,
        /// Foreground fill color.
        color: PaintColor,
        /// Original UTF-8 string covered by this run.
        text: String,
        /// Shaped glyph sequence.
        glyphs: Vec<ShapedGlyph>,
        /// Horizontal advance width (`pt`), or vertical span for upright vertical runs.
        advance_pt: f32,
        /// Clockwise rotation angle around `(x, baseline_y)` in degrees (`0.0` normal, `90.0` vertical sideways).
        rotation_deg: f32,
        /// Optional hyperlink URL.
        href: Option<String>,
        /// Resolved Variable Font axis coordinates applied to this run (empty for static fonts).
        #[serde(skip_serializing_if = "Vec::is_empty")]
        font_variations: Vec<FontVariation>,
        /// Optional BCP 47 language tag for Tagged PDF `/Lang` when differing from document lang.
        #[serde(skip_serializing_if = "Option::is_none")]
        lang: Option<String>,
    },
    /// Vector SVG artwork rendered via `krilla-svg`.
    Svg {
        /// Target bounding box (`pt`).
        rect: RectPt,
        /// Raw UTF-8 SVG XML bytes.
        svg_bytes: Vec<u8>,
    },
    /// Embedded raster bitmap image.
    RasterImage {
        /// Target bounding box (`pt`).
        rect: RectPt,
        /// Encoded image bytes.
        data: Vec<u8>,
        /// Source bitmap format.
        format: ImageFormat,
    },
    /// Smooth PDF native linear gradient shading filling a (possibly rounded) rectangle.
    LinearGradient {
        /// Target bounding box (`pt`).
        rect: RectPt,
        /// Uniform corner radius (`pt`), clamped to `min(w, h) / 2`.
        radius_pt: f32,
        /// Gradient line start X (`pt`).
        x1: f32,
        /// Gradient line start Y (`pt`).
        y1: f32,
        /// Gradient line end X (`pt`).
        x2: f32,
        /// Gradient line end Y (`pt`).
        y2: f32,
        /// Ordered normalized color stops (`offset` in `0.0..=1.0`).
        stops: Vec<GradientStop>,
    },
    /// Smooth PDF native radial gradient shading filling a (possibly rounded) rectangle.
    RadialGradient {
        /// Target bounding box (`pt`).
        rect: RectPt,
        /// Uniform corner radius (`pt`), clamped to `min(w, h) / 2`.
        radius_pt: f32,
        /// Focal circle center X (`pt`).
        fx: f32,
        /// Focal circle center Y (`pt`).
        fy: f32,
        /// Focal circle radius (`pt`).
        fr: f32,
        /// End circle center X (`pt`).
        cx: f32,
        /// End circle center Y (`pt`).
        cy: f32,
        /// End circle radius (`pt`).
        cr: f32,
        /// Ordered normalized color stops (`offset` in `0.0..=1.0`).
        stops: Vec<GradientStop>,
    },
    /// Push a rectangular (or rounded-rectangle) clipping path onto the PDF graphics state stack.
    ClipPush {
        /// Clipping rectangle bounds (`pt`).
        rect: RectPt,
        /// Uniform corner radius (`pt`), clamped to `min(w, h) / 2`.
        radius_pt: f32,
    },
    /// Push an arbitrary vector clipping path (`clip-path: inset()/circle()/ellipse()/polygon()`)
    /// onto the PDF graphics state stack; popped by [`DrawItem::ClipPop`].
    ClipPathPush {
        /// Ordered vector path commands in page coordinates (`pt`).
        commands: Vec<PathCommand>,
        /// When `true`, clip with even-odd winding rule; otherwise non-zero winding rule.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        even_odd: bool,
    },
    /// Pop the most recently pushed [`DrawItem::ClipPush`] or [`DrawItem::ClipPathPush`] clipping path.
    ClipPop,
    /// Push a 2D affine transform `[sx, ky, kx, sy, tx, ty]` onto the PDF graphics state stack.
    TransformPush {
        /// Affine transformation matrix in row-major `[sx, ky, kx, sy, tx, ty]` order.
        matrix: [f32; 6],
    },
    /// Pop the most recently pushed [`DrawItem::TransformPush`] affine transform.
    TransformPop,
    /// Push a CSS `mix-blend-mode` PDF graphics state (`/ExtGState /BM`) onto the graphics state stack.
    BlendModePush {
        /// Compositing blend mode applied until matching [`DrawItem::BlendModePop`].
        mode: crate::style::BlendMode,
    },
    /// Pop the most recently pushed [`DrawItem::BlendModePush`] blend mode.
    BlendModePop,
    /// Push a commercial prepress overprint and/or ISO 19593-1 processing-step layer scope.
    PrepressPush {
        /// Effective overprint mode for subsequent draw items until matching [`DrawItem::PrepressPop`].
        #[serde(default, skip_serializing_if = "crate::style::OverprintMode::is_auto")]
        overprint: crate::style::OverprintMode,
        /// Optional ISO 19593-1 processing step OCG layer for subsequent draw items.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        processing_step: Option<crate::style::ProcessingStep>,
    },
    /// Pop the most recently pushed [`DrawItem::PrepressPush`] prepress scope.
    PrepressPop,
}

/// A single color stop in a [`DrawItem::LinearGradient`] or [`DrawItem::RadialGradient`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GradientStop {
    /// Normalized position along the gradient (`0.0..=1.0`).
    pub offset: f32,
    /// Stop color in sRGBA (or sRGBA preview fallback when `paint` is CMYK/Spot).
    pub color: ColorRgba,
    /// Optional color-space-preserving paint (CMYK / Spot / sRGBA) for commercial PDF/X-4 output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<PaintColor>,
}

impl GradientStop {
    /// Return the effective [`PaintColor`] for this stop.
    pub fn effective_paint(&self) -> PaintColor {
        self.paint.clone().unwrap_or(PaintColor::Rgba(self.color))
    }
}

/// A [`DrawItem`] paired with its PDF [`SemanticTag`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaggedDrawItem {
    /// Semantic accessibility tag.
    pub tag: SemanticTag,
    /// Drawing primitive.
    pub item: DrawItem,
}

/// PDF outline / bookmark entry recorded during pagination.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutlineEntry {
    /// Heading level (`1..=6`).
    pub level: u8,
    /// Plain heading title text.
    pub title: String,
    /// 0-based page index in [`FragmentTree::pages`].
    pub page_index: usize,
    /// Top Y coordinate (`pt`) on the target page.
    pub y_pt: f32,
    /// Optional HTML anchor `id`.
    pub html_id: Option<String>,
    /// Optional explicit initial PDF bookmark expansion state (`bookmark-state: open | closed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
}

/// Recorded anchor target location for cross-references and `target-counter()`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct AnchorTarget {
    /// 0-based physical page index in [`FragmentTree::pages`].
    pub page_index: usize,
    /// Logical display page number (reflects `counter-reset: page N`).
    pub display_page_number: usize,
    /// Top Y coordinate (`pt`).
    pub y_pt: f32,
}

/// Multi-pass pagination convergence metadata (`target-counter()`, `counter(pages)`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ConvergenceInfo {
    /// Total pagination passes executed (`>= 1`).
    pub passes: usize,
    /// Whether page counts and anchor targets stabilized before the pass cap.
    pub converged: bool,
}

/// One laid-out physical page with resolved dimensions, margins, and draw items.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageFragment {
    /// 1-based physical page sequence number.
    pub page_number: usize,
    /// Logical display page number (reflects `counter-reset: page N`).
    pub display_page_number: usize,
    /// Optional CSS `counter(page, <style>)` keyword resolved from `@page` margin boxes
    /// (e.g. `"lower-roman"`, `"upper-roman"`, `"lower-alpha"`, `"decimal"`), used to emit
    /// synchronized PDF `/Catalog /PageLabels`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_counter_style: Option<String>,
    /// Named page selector active on this page, if any.
    pub page_name: Option<String>,
    /// Physical trim page size (`pt`).
    pub size: PageSize,
    /// Physical page margins (`pt`).
    pub margin_pt: PhysicalEdges<f32>,
    /// Commercial print bleed allowance outside the trim box (`pt`).
    pub bleed_pt: f32,
    /// Commercial print crop/registration mark flags.
    pub marks: PageMarks,
    /// Commercial print mark geometry convention (Western single-line vs. Japanese double tonbo).
    #[serde(default, skip_serializing_if = "MarkStyle::is_western")]
    pub marks_style: MarkStyle,
    /// Optional X coordinates (`pt` from trim left edge) where registration-color dashed fold/crease
    /// marks (折りトンボ) are drawn outside `/BleedBox` on imposed spreads and booklets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fold_marks_x_pt: Vec<f32>,
    /// Active baseline/line grid pitch (`pt`) established by `line-grid: create` or
    /// `--sorane-baseline-grid`, if any, used by debug overlays and IR consumers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_grid_pt: Option<f32>,
    /// Ordered draw items (background watermark first, running headers/footers last).
    pub items: Vec<TaggedDrawItem>,
}

/// A layout finding attached to the final physical page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayoutDiagnostic {
    /// One-based physical page.
    pub page: usize,
    /// Stable machine-readable reason.
    pub code: &'static str,
    /// "error" prevents strict export, "warning" is advisory.
    pub severity: &'static str,
    /// Human-readable details.
    pub message: String,
}

/// Complete paginated intermediate representation ready for PDF/SVG/raster backends.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FragmentTree {
    /// Findings from the final pagination pass only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<LayoutDiagnostic>,
    /// Ordered physical pages.
    pub pages: Vec<PageFragment>,
    /// Document outline entries collected from headings.
    pub outlines: Vec<OutlineEntry>,
    /// Anchor coordinates keyed deterministically by HTML `id`.
    pub anchors: BTreeMap<String, AnchorTarget>,
    /// Multi-pass convergence status for cross-references and page totals.
    pub convergence: ConvergenceInfo,
    /// Collected back-of-book index entries recorded from `data-index` / `data-index-term`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub index_entries: Vec<IndexEntry>,
    /// Document-level writing mode / reading progression (`HorizontalTb`, `VerticalRl`, `VerticalLr`),
    /// used by the PDF backend to emit `/ViewerPreferences << /Direction /R2L >>` for Japanese vertical books.
    #[serde(default, skip_serializing_if = "is_horizontal_tb")]
    pub reading_progression: crate::style::WritingMode,
}

pub(super) fn is_horizontal_tb(wm: &crate::style::WritingMode) -> bool {
    *wm == crate::style::WritingMode::HorizontalTb
}

/// One missing glyph (`.notdef`, `glyph_id == 0`) detected during preflight audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingGlyphEntry {
    /// 1-based physical page number.
    pub page: usize,
    /// Unicode scalar value at the glyph's cluster offset (e.g. `"U+4E00"`), or `"unknown"`.
    pub codepoint: String,
    /// The offending character at the cluster offset.
    pub character: String,
    /// Font face index inside [`crate::font::FontBundle`].
    pub font_id: usize,
    /// Human-readable font name (explicit family, OpenType family, or fallback label).
    pub font_name: String,
    /// Collection face index within the font file.
    pub face_index: u32,
    /// Compact context snippet from the containing [`DrawItem::TextRun`].
    pub context: String,
}

impl FragmentTree {
    /// Audit all laid-out [`DrawItem::TextRun`] glyphs across every page and return every
    /// `.notdef` (`glyph_id == 0`) occurrence with page number, Unicode code point, font face,
    /// and surrounding text context.
    pub fn audit_missing_glyphs(&self, fonts: &crate::font::FontBundle) -> Vec<MissingGlyphEntry> {
        let faces = fonts.faces();
        let mut out = Vec::new();
        for page in &self.pages {
            for tagged in &page.items {
                let DrawItem::TextRun {
                    font_id,
                    text,
                    glyphs,
                    ..
                } = &tagged.item
                else {
                    continue;
                };
                for g in glyphs {
                    if g.glyph_id != 0 {
                        continue;
                    }
                    let cluster = (g.cluster as usize).min(text.len());
                    let ch = text.get(cluster..).and_then(|s| s.chars().next());
                    let (codepoint, character) = match ch {
                        Some(c) => (format!("U+{:04X}", c as u32), c.to_string()),
                        None => ("unknown".to_owned(), String::new()),
                    };
                    let (font_name, face_index) = match faces.get(font_id.0) {
                        Some(f) => {
                            let label = f
                                .family
                                .as_deref()
                                .or_else(|| f.open_type_families.first().map(String::as_str))
                                .unwrap_or("unnamed")
                                .to_owned();
                            (label, f.face_index)
                        }
                        None => (format!("font#{}", font_id.0), 0),
                    };
                    let context = compact_context_snippet(text, cluster);
                    out.push(MissingGlyphEntry {
                        page: page.page_number,
                        codepoint,
                        character,
                        font_id: font_id.0,
                        font_name,
                        face_index,
                        context,
                    });
                }
            }
        }
        out
    }

    /// Analyze paginated book structure (台割 / signature plan) for commercial offset binding.
    ///
    /// Reports total pages, blank pages, signature count and padding needed for `signature_pages`
    /// (clamped to `>= 4`, typically `4`, `8`, `16`, or `32`), chapter start/end ranges and
    /// recto-opening alignment, and warnings for trailing short pages (`1..=3` body text lines).
    pub fn analyze_book_structure(&self, signature_pages: usize) -> BookStructureReport {
        let sig_pages = signature_pages.max(4);
        let total_pages = self.pages.len();
        let signature_count = if total_pages == 0 {
            0
        } else {
            total_pages.div_ceil(sig_pages)
        };
        let padded_pages = signature_count * sig_pages;
        let padding_pages_needed = padded_pages.saturating_sub(total_pages);

        let mut blank_pages = Vec::new();
        let mut page_line_counts: Vec<usize> = Vec::with_capacity(total_pages);
        let mut page_has_non_text_media: Vec<bool> = Vec::with_capacity(total_pages);
        let is_vertical = self.reading_progression.is_vertical();

        for (idx, page) in self.pages.iter().enumerate() {
            let mut has_content = false;
            let mut has_media = false;
            let mut line_buckets: Vec<i32> = Vec::new();

            for tagged in &page.items {
                if matches!(tagged.tag, SemanticTag::Artifact) {
                    continue;
                }
                match &tagged.item {
                    DrawItem::ClipPush { .. }
                    | DrawItem::ClipPathPush { .. }
                    | DrawItem::ClipPop
                    | DrawItem::TransformPush { .. }
                    | DrawItem::TransformPop
                    | DrawItem::BlendModePush { .. }
                    | DrawItem::BlendModePop
                    | DrawItem::PrepressPush { .. }
                    | DrawItem::PrepressPop => {}
                    DrawItem::TextRun {
                        x,
                        baseline_y,
                        text,
                        ..
                    } => {
                        if !text.trim().is_empty() {
                            has_content = true;
                            let axis = if is_vertical { *x } else { *baseline_y };
                            let bucket = (axis / 3.0).round() as i32;
                            if !line_buckets.iter().any(|&b| (b - bucket).abs() <= 1) {
                                line_buckets.push(bucket);
                            }
                        }
                    }
                    DrawItem::Svg { .. } | DrawItem::RasterImage { .. } => {
                        has_content = true;
                        has_media = true;
                    }
                    DrawItem::Rect { .. }
                    | DrawItem::RoundedRect { .. }
                    | DrawItem::Path { .. }
                    | DrawItem::Line { .. }
                    | DrawItem::LinearGradient { .. }
                    | DrawItem::RadialGradient { .. } => {
                        has_content = true;
                    }
                }
            }
            if !has_content {
                blank_pages.push(idx + 1);
            }
            page_line_counts.push(line_buckets.len());
            page_has_non_text_media.push(has_media);
        }

        // Derive chapters from the shallowest outline level present (typically `h1`).
        let chapter_level = self.outlines.iter().map(|o| o.level).min();
        let mut chapters = Vec::new();
        if let Some(min_lvl) = chapter_level {
            let top_entries: Vec<&OutlineEntry> = self
                .outlines
                .iter()
                .filter(|o| o.level == min_lvl)
                .collect();
            for (i, entry) in top_entries.iter().enumerate() {
                let start_page = (entry.page_index + 1).min(total_pages.max(1));
                let next_start = top_entries
                    .get(i + 1)
                    .map(|n| n.page_index + 1)
                    .unwrap_or(total_pages + 1);
                let end_page = next_start
                    .saturating_sub(1)
                    .max(start_page)
                    .min(total_pages);
                let page_count = if total_pages == 0 {
                    0
                } else {
                    end_page.saturating_sub(start_page) + 1
                };
                chapters.push(ChapterPlanEntry {
                    title: entry.title.clone(),
                    level: entry.level,
                    start_page,
                    end_page,
                    page_count,
                    starts_on_recto: start_page % 2 == 1,
                });
            }
        }

        // Inspect trailing pages of each chapter (and final non-blank page of the book) for short pages (1..=3 lines).
        let mut candidate_end_pages = BTreeSet::new();
        for ch in &chapters {
            if ch.page_count >= 2 && ch.end_page >= 1 {
                // Skip blank page inserted before next chapter; inspect the last non-blank page of the chapter.
                let mut p = ch.end_page;
                while p > ch.start_page && blank_pages.contains(&p) {
                    p -= 1;
                }
                if p > ch.start_page {
                    candidate_end_pages.insert(p);
                }
            }
        }
        if total_pages >= 2 {
            let mut last = total_pages;
            while last > 1 && blank_pages.contains(&last) {
                last -= 1;
            }
            if last > 1 {
                candidate_end_pages.insert(last);
            }
        }

        let mut short_page_warnings = Vec::new();
        for p in candidate_end_pages {
            let idx = p - 1;
            let lines = page_line_counts.get(idx).copied().unwrap_or(0);
            let has_media = page_has_non_text_media.get(idx).copied().unwrap_or(false);
            if !has_media && (1..=3).contains(&lines) {
                short_page_warnings.push(ShortPageWarning {
                    page: p,
                    line_count: lines,
                    message: format!(
                        "page {p} ends a section with only {lines} text line(s); consider tightening tracking or copyfitting"
                    ),
                });
            }
        }

        BookStructureReport {
            total_pages,
            blank_pages,
            signature_pages: sig_pages,
            signature_count,
            padded_pages,
            padding_pages_needed,
            chapters,
            short_page_warnings,
        }
    }
}

/// One chapter span in a commercial book structure / signature plan (台割).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChapterPlanEntry {
    /// Chapter heading title.
    pub title: String,
    /// Outline heading level (`1..=6`).
    pub level: u8,
    /// 1-based physical starting page.
    pub start_page: usize,
    /// 1-based physical ending page.
    pub end_page: usize,
    /// Number of physical pages spanned by this chapter.
    pub page_count: usize,
    /// Whether this chapter opens on a recto (odd-numbered) page.
    pub starts_on_recto: bool,
}

/// Warning emitted when a chapter or document ends on a nearly-empty trailing page (`1..=3` lines).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShortPageWarning {
    /// 1-based physical page number.
    pub page: usize,
    /// Estimated body text line count on this page.
    pub line_count: usize,
    /// Human-readable editorial diagnostic.
    pub message: String,
}

/// Commercial book structure / signature plan (台割) diagnostic report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BookStructureReport {
    /// Total physical page count before signature padding.
    pub total_pages: usize,
    /// 1-based physical page numbers that contain no non-artifact body content.
    pub blank_pages: Vec<usize>,
    /// Pages per press signature (折り丁, typically `4`, `8`, `16`, or `32`).
    pub signature_pages: usize,
    /// Total signatures required (`ceil(total_pages / signature_pages)`).
    pub signature_count: usize,
    /// Total padded page count (`signature_count * signature_pages`).
    pub padded_pages: usize,
    /// Additional blank pages required to complete the final signature (`padded_pages - total_pages`).
    pub padding_pages_needed: usize,
    /// Ordered top-level chapters extracted from the document outline.
    pub chapters: Vec<ChapterPlanEntry>,
    /// Trailing short-page / widow-page warnings (`1..=3` text lines at chapter or book end).
    pub short_page_warnings: Vec<ShortPageWarning>,
}

pub(super) fn compact_context_snippet(text: &str, byte_offset: usize) -> String {
    let mut char_indices: Vec<(usize, char)> = text.char_indices().collect();
    if char_indices.is_empty() {
        return String::new();
    }
    let pos = char_indices
        .iter()
        .position(|&(b, _)| b >= byte_offset)
        .unwrap_or(char_indices.len().saturating_sub(1));
    let start = pos.saturating_sub(8);
    let end = (pos + 9).min(char_indices.len());
    char_indices
        .drain(start..end)
        .map(|(_, c)| if c.is_control() { ' ' } else { c })
        .collect()
}

/// One collected back-of-book index reference recorded during pagination.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct IndexEntry {
    /// Deterministic collation key (defaults to lowercased `term` unless `data-index-sort` is set).
    pub sort_key: String,
    /// Primary index term displayed in the generated index.
    pub term: String,
    /// Optional secondary sub-entry displayed indented beneath `term`.
    pub subterm: Option<String>,
    /// Display page number where this term occurred.
    pub page_number: usize,
    /// Anchor ID (`#id`) targeting this occurrence for clickable PDF index links.
    pub anchor_id: String,
}

/// Collected heading entry for engine-built-in `<nav role="doc-toc" data-toc-auto>` expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::layout) struct TocEntry {
    /// Heading outline level (`1..=6`).
    pub level: u8,
    /// Evaluated `::before` generated prefix (e.g. `"第1章 "`).
    pub prefix: String,
    /// Plain heading text without generated prefixes/suffixes.
    pub title: String,
    /// Resolved or synthesized anchor ID (`#id`) for clickable internal links.
    pub anchor_id: String,
    /// Display page number where this heading occurred.
    pub display_page_number: usize,
}

/// Deduplicate and compress sorted or unsorted page numbers into inclusive `(start, end)` ranges.
///
/// For example, `[5, 2, 1, 2, 3, 7, 8, 9]` becomes `[(1, 3), (5, 5), (7, 9)]`.
pub fn compress_page_ranges(pages: &[usize]) -> Vec<(usize, usize)> {
    if pages.is_empty() {
        return Vec::new();
    }
    let mut sorted = pages.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = Vec::new();
    let mut start = sorted[0];
    let mut end = sorted[0];
    for &p in &sorted[1..] {
        if p == end + 1 {
            end = p;
        } else {
            out.push((start, end));
            start = p;
            end = p;
        }
    }
    out.push((start, end));
    out
}

#[derive(Debug, Clone)]
pub(super) struct PreparedFootnote {
    pub(super) seq: usize,
    pub(super) box_id: BoxId,
    pub(super) stream: Option<String>,
    pub(super) display: FootnoteDisplay,
    pub(super) policy: FootnotePolicy,
    pub(super) lines: Vec<ShapedLine>,
    pub(super) inline_width_pt: f32,
    pub(super) height_pt: f32,
}

pub(super) type SavedColumnState = (u8, f32, Option<(PaintColor, f32)>);

#[derive(Debug, Clone)]
pub(super) struct PreparedPageFloat {
    pub(super) height_pt: f32,
    pub(super) items: Vec<TaggedDrawItem>,
}

/// Visual decoration descriptor for a container box that may fragment across pages or columns.
#[derive(Debug, Clone)]
pub(super) struct ContainerChromeSpec {
    pub(super) fill: Option<PaintColor>,
    pub(super) background_image: Option<String>,
    pub(super) background_size: Option<String>,
    pub(super) background_position: Option<String>,
    pub(super) background_repeat: Option<String>,
    pub(super) box_shadow: Option<String>,
    pub(super) stroke: Option<(PaintColor, f32)>,
    pub(super) border_style: crate::style::BorderStyle,
    pub(super) accent_bar: Option<(PaintColor, f32)>,
    pub(super) radius_pt: f32,
    pub(super) radii_pt: [f32; 4],
    pub(super) pad_block_start: f32,
    pub(super) clone_decorations: bool,
}

/// Coordinate geometry for an active container frame in horizontal or vertical writing mode.
#[derive(Debug, Clone)]
pub(super) enum ActiveContainerAxis {
    Horizontal {
        left_offset_pt: f32,
        box_width_pt: Option<f32>,
        right_offset_pt: f32,
        start_y: f32,
    },
    Vertical {
        start_x: f32,
        top_indent_pt: f32,
    },
}

/// Stack entry tracking an open container box whose background/border/accent chrome spans breaks.
#[derive(Debug, Clone)]
pub(super) struct ActiveContainerFrame {
    pub(super) spec: ContainerChromeSpec,
    pub(super) axis: ActiveContainerAxis,
    pub(super) bg_insert_idx: usize,
    pub(super) is_first_fragment: bool,
}

/// Resolve a block/replaced box's horizontal `(box_x, box_w)` within `[avail_x, avail_x + avail_w]`,
/// honoring `width` (`inline_size`), `min-width`, `max-width`, `box-sizing`, and `margin-left`/`margin-right` (`auto` centering).
pub(super) fn resolve_horizontal_box_bounds(
    style: &ComputedStyle,
    avail_x: f32,
    avail_w: f32,
) -> (f32, f32) {
    let fs = style.font_size_pt.clamp(6.0, 48.0);
    let root_fs = style.root_font_size_pt();
    let safe_avail = avail_w.max(24.0);
    let ml_auto = matches!(style.margin.inline_start, LengthPercentage::Auto);
    let mr_auto = matches!(style.margin.inline_end, LengthPercentage::Auto);
    let ml_pt = style
        .margin
        .inline_start
        .to_pt(fs, root_fs, Some(safe_avail))
        .unwrap_or(0.0)
        .max(0.0);
    let mr_pt = style
        .margin
        .inline_end
        .to_pt(fs, root_fs, Some(safe_avail))
        .unwrap_or(0.0)
        .max(0.0);

    let extra_inline_pt = if style.box_sizing() == crate::style::BoxSizing::ContentBox {
        let pad_l = style
            .padding
            .inline_start
            .to_pt(fs, root_fs, Some(safe_avail))
            .unwrap_or(0.0)
            .max(0.0);
        let pad_r = style
            .padding
            .inline_end
            .to_pt(fs, root_fs, Some(safe_avail))
            .unwrap_or(0.0)
            .max(0.0);
        pad_l
            + pad_r
            + style.border_width.inline_start.max(0.0)
            + style.border_width.inline_end.max(0.0)
    } else {
        0.0
    };

    let mut w = style
        .inline_size
        .to_pt(fs, root_fs, Some(safe_avail))
        .map(|v| v + extra_inline_pt)
        .unwrap_or_else(|| (safe_avail - ml_pt - mr_pt).max(24.0));
    if let Some(max_w) = style
        .max_inline_size
        .and_then(|lp| lp.to_pt(fs, root_fs, Some(safe_avail)))
    {
        w = w.min(max_w + extra_inline_pt);
    }
    if let Some(min_w) = style
        .min_inline_size
        .and_then(|lp| lp.to_pt(fs, root_fs, Some(safe_avail)))
    {
        w = w.max(min_w + extra_inline_pt);
    }
    w = w.clamp(24.0, safe_avail);

    let box_x = if ml_auto && mr_auto {
        avail_x + ((safe_avail - w) * 0.5).max(0.0)
    } else if ml_auto {
        avail_x + (safe_avail - w - mr_pt).max(0.0)
    } else {
        avail_x + ml_pt
    };
    (box_x, w)
}

/// Active horizontal `float: left | right` exclusion zone on the current page/column.
#[derive(Debug, Clone, Copy)]
pub(super) struct ActiveInlineFloat {
    /// `false` for left float, `true` for right float.
    pub(super) is_right: bool,
    /// Horizontal exclusion width including gutter (`pt`).
    pub(super) width_pt: f32,
    /// Top Y coordinate (`pt`).
    pub(super) top_y: f32,
    /// Bottom Y coordinate including vertical clearance (`pt`).
    pub(super) bottom_y: f32,
}

pub(super) fn shift_draw_items_y(items: &mut [TaggedDrawItem], dy: f32) {
    shift_draw_items_xy(items, 0.0, dy);
}

pub(super) fn shift_draw_items_xy(items: &mut [TaggedDrawItem], dx: f32, dy: f32) {
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    for ti in items {
        match &mut ti.item {
            DrawItem::Rect { rect, .. }
            | DrawItem::RoundedRect { rect, .. }
            | DrawItem::Svg { rect, .. }
            | DrawItem::RasterImage { rect, .. }
            | DrawItem::ClipPush { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            DrawItem::LinearGradient {
                rect,
                x1,
                y1,
                x2,
                y2,
                ..
            } => {
                rect.x += dx;
                rect.y += dy;
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            DrawItem::RadialGradient {
                rect,
                fx,
                fy,
                cx,
                cy,
                ..
            } => {
                rect.x += dx;
                rect.y += dy;
                *fx += dx;
                *fy += dy;
                *cx += dx;
                *cy += dy;
            }
            DrawItem::TransformPush { matrix } => {
                // Conjugate `A` by translation `T(dx, dy)`: `A' = T(d) * A * T(-d)` so transformed
                // subtrees stay aligned when shifted onto imposed spreads or paginated bands.
                let [sx, ky, kx, sy, tx, ty] = *matrix;
                matrix[4] = tx + dx - sx * dx - kx * dy;
                matrix[5] = ty + dy - ky * dx - sy * dy;
            }
            DrawItem::ClipPop
            | DrawItem::TransformPop
            | DrawItem::BlendModePush { .. }
            | DrawItem::BlendModePop
            | DrawItem::PrepressPush { .. }
            | DrawItem::PrepressPop => {}
            DrawItem::Line { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            DrawItem::Path { commands, .. } | DrawItem::ClipPathPush { commands, .. } => {
                for cmd in commands {
                    match cmd {
                        PathCommand::MoveTo { x, y } | PathCommand::LineTo { x, y } => {
                            *x += dx;
                            *y += dy;
                        }
                        PathCommand::CubicTo {
                            cx1,
                            cy1,
                            cx2,
                            cy2,
                            x,
                            y,
                        } => {
                            *cx1 += dx;
                            *cy1 += dy;
                            *cx2 += dx;
                            *cy2 += dy;
                            *x += dx;
                            *y += dy;
                        }
                        PathCommand::Close => {}
                    }
                }
            }
            DrawItem::TextRun { x, baseline_y, .. } => {
                *x += dx;
                *baseline_y += dy;
            }
        }
    }
}

pub(super) fn scale_paint_alpha(paint: &mut PaintColor, opacity: f32) {
    match paint {
        PaintColor::Rgba(c) => {
            c.a = (f32::from(c.a) * opacity).round().clamp(0.0, 255.0) as u8;
        }
        PaintColor::Cmyk { a, .. } => {
            *a = (f32::from(*a) * opacity).round().clamp(0.0, 255.0) as u8;
        }
        PaintColor::Spot { fallback, .. } => {
            fallback.a = (f32::from(fallback.a) * opacity).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Multiply alpha channels across all emitted vector/text primitives by `opacity` (`0.0..=1.0`).
pub(super) fn apply_opacity_to_draw_items(items: &mut [TaggedDrawItem], opacity: f32) {
    let op = opacity.clamp(0.0, 1.0);
    if op >= 0.999 {
        return;
    }
    for ti in items {
        match &mut ti.item {
            DrawItem::Rect { fill, stroke, .. }
            | DrawItem::RoundedRect { fill, stroke, .. }
            | DrawItem::Path { fill, stroke, .. } => {
                if let Some(f) = fill {
                    scale_paint_alpha(f, op);
                }
                if let Some((s, _)) = stroke {
                    scale_paint_alpha(s, op);
                }
            }
            DrawItem::Line { color, .. } | DrawItem::TextRun { color, .. } => {
                scale_paint_alpha(color, op);
            }
            DrawItem::LinearGradient { stops, .. } | DrawItem::RadialGradient { stops, .. } => {
                for stop in stops {
                    stop.color.a = (f32::from(stop.color.a) * op).round().clamp(0.0, 255.0) as u8;
                    if let Some(ref mut paint) = stop.paint {
                        scale_paint_alpha(paint, op);
                    }
                }
            }
            DrawItem::Svg { .. }
            | DrawItem::RasterImage { .. }
            | DrawItem::ClipPush { .. }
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
}

pub(super) fn parse_column_rule(raw: &str) -> Option<(PaintColor, f32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut width_pt = 0.5_f32;
    let mut color = PaintColor::rgb(136, 136, 136);
    // Split on ASCII whitespace outside parentheses so `device-cmyk(...)` / `rgb(...)` stay intact.
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&trimmed[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&trimmed[s..]);
    }
    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "none" | "hidden" | "solid" | "dashed" | "dotted" | "double"
        ) {
            if lower == "none" || lower == "hidden" {
                return None;
            }
            continue;
        }
        if let Some(c) = parse_css_paint_color(tok) {
            color = c;
        } else if let Some(pt) =
            parse_length_percentage(tok).and_then(|l| l.to_pt(12.0, 12.0, None))
        {
            width_pt = pt.max(0.25);
        } else if lower == "thin" {
            width_pt = 0.5;
        } else if lower == "medium" {
            width_pt = 1.0;
        } else if lower == "thick" {
            width_pt = 2.0;
        }
    }
    Some((color, width_pt))
}

pub(super) struct RawTableCell {
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) colspan: usize,
    pub(super) rowspan: usize,
    pub(super) is_header: bool,
    pub(super) header_scope: HeaderScope,
    pub(super) box_id: BoxId,
}

pub(super) enum TableCellFlowItem {
    Line {
        y_offset: f32,
        x_offset: f32,
        line: ShapedLine,
    },
    PreBackground {
        y_offset: f32,
        w: f32,
        h: f32,
        fill: PaintColor,
        stroke: Option<(PaintColor, f32)>,
    },
    Svg {
        y_offset: f32,
        x_offset: f32,
        w: f32,
        h: f32,
        svg_bytes: Vec<u8>,
    },
    RasterImage {
        y_offset: f32,
        x_offset: f32,
        w: f32,
        h: f32,
        data: Vec<u8>,
        format: ImageFormat,
    },
}

pub(super) struct PlacedTableCell {
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) colspan: usize,
    pub(super) rowspan: usize,
    pub(super) is_header: bool,
    pub(super) header_scope: HeaderScope,
    pub(super) box_id: BoxId,
    pub(super) items: Vec<TableCellFlowItem>,
    pub(super) content_h: f32,
    pub(super) pad_top: f32,
    pub(super) pad_bottom: f32,
    pub(super) pad_left: f32,
}

pub(super) struct MeasuredTableSection<'a> {
    pub(super) row_ids: &'a [BoxId],
    pub(super) row_heights: Vec<f32>,
    pub(super) cells: Vec<PlacedTableCell>,
}

pub(super) fn compute_row_groups(
    row_count: usize,
    cells: &[PlacedTableCell],
) -> Vec<std::ops::Range<usize>> {
    let mut groups = Vec::new();
    let mut r = 0usize;
    while r < row_count {
        let g_start = r;
        let mut g_end = r + 1;
        loop {
            let mut expanded = false;
            for c in cells {
                let cell_end = c.row.saturating_add(c.rowspan).min(row_count);
                if c.row >= g_start && c.row < g_end && cell_end > g_end {
                    g_end = cell_end;
                    expanded = true;
                }
            }
            if !expanded {
                break;
            }
        }
        groups.push(g_start..g_end);
        r = g_end;
    }
    groups
}

pub(super) fn resolve_target_id(
    target: &str,
    dom_node: Option<crate::dom::NodeId>,
    href: Option<&str>,
    dom: &crate::dom::Dom,
) -> Option<String> {
    let trimmed = target.trim();
    if let Some(pos) = trimmed.to_ascii_lowercase().find("attr(") {
        let rest = &trimmed[pos + "attr(".len()..];
        let end = rest.find(')').unwrap_or(rest.len());
        let attr_name = rest[..end].split_whitespace().next().unwrap_or("href");
        let raw_val = dom_node.and_then(|nid| dom.attr(nid, attr_name)).or(href)?;
        let id = raw_val.trim().trim_start_matches('#');
        return (!id.is_empty()).then(|| id.to_owned());
    }
    let id = trimmed
        .trim_matches(|c| matches!(c, '"' | '\''))
        .trim_start_matches('#');
    (!id.is_empty()).then(|| id.to_owned())
}

pub(super) trait DomClassExt {
    fn is_some_class(&self, node: Option<crate::dom::NodeId>, cls: &str) -> bool;
}

impl DomClassExt for crate::dom::Dom {
    fn is_some_class(&self, node: Option<crate::dom::NodeId>, cls: &str) -> bool {
        node.is_some_and(|nid| self.has_class(nid, cls))
    }
}

/// Per-page tracking record for GCPM running strings and running elements.
#[derive(Debug, Clone, Default)]
pub(in crate::layout) struct RunningEntry<T> {
    pub(in crate::layout) start: Option<T>,
    pub(in crate::layout) first: Option<T>,
    pub(in crate::layout) last: Option<T>,
}

impl<T> RunningEntry<T> {
    pub(in crate::layout) fn record(&mut self, value: T)
    where
        T: Clone,
    {
        if self.first.is_none() {
            self.first = Some(value.clone());
        }
        self.last = Some(value);
    }

    pub(in crate::layout) fn resolve(&self, policy: &str) -> Option<&T> {
        match policy {
            "start" => self.start.as_ref(),
            "last" => self.last.as_ref().or(self.start.as_ref()),
            "first-except" => {
                if self.first.is_some() {
                    None
                } else {
                    self.start.as_ref()
                }
            }
            _ => self.first.as_ref().or(self.start.as_ref()),
        }
    }
}

/// Captured inline representation of a GCPM `position: running(<ident>)` element.
#[derive(Debug, Clone, Default)]
pub(in crate::layout) struct RunningElementData {
    pub(in crate::layout) text: String,
    pub(in crate::layout) spans: Vec<InlineSpan>,
}

/// Scoped CSS Lists & Counters Level 3 counter stack store.
#[derive(Debug, Clone, Default)]
pub(in crate::layout) struct CounterState {
    stacks: BTreeMap<String, Vec<(usize, i32)>>,
}

impl CounterState {
    pub(in crate::layout) fn reset(&mut self, name: &str, value: i32, parent_depth: usize) {
        let stack = self.stacks.entry(name.to_owned()).or_default();
        if let Some(top) = stack.last_mut()
            && top.0 == parent_depth
        {
            top.1 = value;
        } else {
            stack.push((parent_depth, value));
        }
    }

    pub(in crate::layout) fn set(&mut self, name: &str, value: i32, parent_depth: usize) {
        let stack = self.stacks.entry(name.to_owned()).or_default();
        if let Some(top) = stack.last_mut() {
            top.1 = value;
        } else {
            stack.push((parent_depth, value));
        }
    }

    pub(in crate::layout) fn increment(&mut self, name: &str, delta: i32, parent_depth: usize) {
        let stack = self.stacks.entry(name.to_owned()).or_default();
        if let Some(top) = stack.last_mut() {
            top.1 = top.1.saturating_add(delta);
        } else {
            stack.push((parent_depth, delta));
        }
    }

    pub(in crate::layout) fn leave_depth(&mut self, self_depth: usize) {
        for stack in self.stacks.values_mut() {
            while stack.last().is_some_and(|&(d, _)| d >= self_depth) {
                stack.pop();
            }
        }
        self.stacks.retain(|_, stack| !stack.is_empty());
    }

    pub(in crate::layout) fn current_value(&self, name: &str) -> i32 {
        self.stacks
            .get(name)
            .and_then(|s| s.last())
            .map_or(0, |&(_, v)| v)
    }

    pub(in crate::layout) fn all_values(&self, name: &str) -> Vec<i32> {
        match self.stacks.get(name) {
            Some(s) if !s.is_empty() => s.iter().map(|&(_, v)| v).collect(),
            _ => vec![0],
        }
    }

    pub(in crate::layout) fn snapshot_values(&self) -> BTreeMap<String, Vec<i32>> {
        self.stacks
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(k, s)| (k.clone(), s.iter().map(|&(_, v)| v).collect()))
            .collect()
    }
}

/// Captured text fragments for a box ID used to resolve `target-text()`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::layout) struct AnchorText {
    /// Text content of the element itself (excluding `::before`/`::after`).
    pub content: String,
    /// Generated `::before` text content.
    pub before: String,
    /// Generated `::after` text content.
    pub after: String,
    /// First extended grapheme/character of `content`.
    pub first_letter: String,
}

impl AnchorText {
    /// Select the text slice requested by `target-text(target, <mode>)`.
    pub(in crate::layout) fn select(&self, mode: &str) -> &str {
        match mode.trim().to_ascii_lowercase().as_str() {
            "before" => &self.before,
            "after" => &self.after,
            "first-letter" => &self.first_letter,
            _ => &self.content,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::layout) fn eval_margin_box_spans(
    content: &ContentValue,
    running_strings: &BTreeMap<String, RunningEntry<String>>,
    running_elements: &BTreeMap<String, RunningEntry<RunningElementData>>,
    page_counters: &BTreeMap<String, Vec<i32>>,
    counter_styles: &CounterStyleRegistry,
    display_page: usize,
    total_pages: usize,
    font_size_pt: f32,
    bold: bool,
    italic: bool,
    font_family: Option<&str>,
    letter_spacing_pt: f32,
    paint: PaintColor,
) -> Vec<InlineSpan> {
    let ContentValue::Items(items) = content else {
        return Vec::new();
    };
    let make_span = |text: String| -> InlineSpan {
        let has_newline = text.contains('\n');
        let mut span = InlineSpan::plain_paint(text, font_size_pt, bold, false, paint.clone());
        span.italic = italic;
        span.font_family = font_family.map(str::to_owned);
        span.letter_spacing_pt = letter_spacing_pt;
        if has_newline {
            span.preserve_whitespace = true;
        }
        span
    };
    let mut out = Vec::new();
    for item in items {
        match item {
            ContentItem::Text(t) => {
                if !t.is_empty() {
                    out.push(make_span(t.clone()));
                }
            }
            ContentItem::StringRef { name, policy } => {
                if let Some(v) = running_strings.get(name).and_then(|e| e.resolve(policy))
                    && !v.is_empty()
                {
                    out.push(make_span(v.clone()));
                }
            }
            ContentItem::Element { name, policy } => {
                if let Some(el) = running_elements.get(name).and_then(|e| e.resolve(policy)) {
                    if !el.spans.is_empty() {
                        for s in &el.spans {
                            let mut cloned = s.clone();
                            if cloned.font_family.is_none() && font_family.is_some() {
                                cloned.font_family = font_family.map(str::to_owned);
                            }
                            if letter_spacing_pt != 0.0 && cloned.letter_spacing_pt == 0.0 {
                                cloned.letter_spacing_pt = letter_spacing_pt;
                            }
                            out.push(cloned);
                        }
                    } else if !el.text.is_empty() {
                        out.push(make_span(el.text.clone()));
                    }
                }
            }
            ContentItem::Counter { name, style } => {
                let val = match name.as_str() {
                    "page" => display_page as i32,
                    "pages" => total_pages as i32,
                    _ => page_counters
                        .get(name)
                        .and_then(|s| s.last())
                        .copied()
                        .unwrap_or(0),
                };
                let formatted = counter_styles.format_representation(val, style.as_deref());
                if !formatted.is_empty() {
                    out.push(make_span(formatted));
                }
            }
            ContentItem::Counters {
                name,
                separator,
                style,
            } => {
                let vals = page_counters
                    .get(name)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.as_slice())
                    .unwrap_or(&[0]);
                let formatted = vals
                    .iter()
                    .map(|&v| counter_styles.format_representation(v, style.as_deref()))
                    .collect::<Vec<_>>()
                    .join(separator);
                if !formatted.is_empty() {
                    out.push(make_span(formatted));
                }
            }
            _ => {}
        }
    }
    out
}

pub(super) fn contains_replaced(tree: &LogicalBoxTree, box_id: BoxId) -> bool {
    contains_replaced_depth(tree, box_id, 0)
}

pub(super) fn contains_replaced_depth(tree: &LogicalBoxTree, box_id: BoxId, depth: usize) -> bool {
    if depth >= 256 {
        return false;
    }
    let b = tree.get(box_id);
    if matches!(b.kind, BoxKind::Replaced(_)) {
        return true;
    }
    if b.kind.is_block_level() {
        return false;
    }
    b.children
        .iter()
        .any(|&cid| contains_replaced_depth(tree, cid, depth + 1))
}

pub(super) fn collect_plain_text(tree: &LogicalBoxTree, box_id: BoxId) -> String {
    let mut out = String::new();
    append_plain_text_depth(tree, box_id, &mut out, 0);
    out
}

pub(super) fn append_plain_text_depth(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    out: &mut String,
    depth: usize,
) {
    if depth >= 256 {
        return;
    }
    let b = tree.get(box_id);
    match &b.kind {
        BoxKind::Text(t) => out.push_str(t),
        BoxKind::LineBreak => out.push('\n'),
        BoxKind::Replaced(ReplacedKind::MathMl { xml }) => out.push_str(&strip_xml_tags(xml)),
        BoxKind::Footnote | BoxKind::Sidenote | BoxKind::Generated { .. } => {}
        _ => {
            for &cid in &b.children {
                append_plain_text_depth(tree, cid, out, depth + 1);
            }
        }
    }
}

pub(super) fn strip_xml_tags(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut in_tag = false;
    for ch in xml.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Build a [`DrawItem::RoundedRect`] when `radius_pt > 0.05`, otherwise [`DrawItem::Rect`].
pub(super) fn make_rect_item(
    rect: RectPt,
    radius_pt: f32,
    fill: Option<PaintColor>,
    stroke: Option<(PaintColor, f32)>,
) -> DrawItem {
    if radius_pt > 0.05 {
        DrawItem::RoundedRect {
            rect,
            radius_pt,
            fill,
            stroke,
        }
    } else {
        DrawItem::Rect { rect, fill, stroke }
    }
}

const MAX_LINE_SEGMENTS: usize = 4096;
const MAX_LINE_LEN_PT: f32 = 100_000.0;

/// Emit a straight line segment styled with `solid`, `dashed`, `dotted`, or `double`.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_styled_line(
    out: &mut Vec<DrawItem>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: &PaintColor,
    width_pt: f32,
    style: crate::style::BorderStyle,
) {
    use crate::style::BorderStyle;
    if !x1.is_finite()
        || !y1.is_finite()
        || !x2.is_finite()
        || !y2.is_finite()
        || !width_pt.is_finite()
        || width_pt <= 0.0
        || style == BorderStyle::None
    {
        return;
    }
    let width_pt = width_pt.min(1000.0);
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len = dx.hypot(dy);
    if !len.is_finite() || len <= 0.01 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let len = len.min(MAX_LINE_LEN_PT);
    let end_x = x1 + ux * len;
    let end_y = y1 + uy * len;
    match style {
        BorderStyle::Solid => {
            out.push(DrawItem::Line {
                x1,
                y1,
                x2: end_x,
                y2: end_y,
                color: color.clone(),
                width_pt,
            });
        }
        BorderStyle::Dashed => {
            let dash = (width_pt * 3.5).max(3.0);
            let gap = (width_pt * 2.0).max(2.0);
            let step = (dash + gap).max(len / MAX_LINE_SEGMENTS as f32);
            let mut t = 0.0_f32;
            let mut emitted = 0usize;
            while t < len && emitted < MAX_LINE_SEGMENTS {
                let t_end = (t + dash).min(len);
                out.push(DrawItem::Line {
                    x1: x1 + ux * t,
                    y1: y1 + uy * t,
                    x2: x1 + ux * t_end,
                    y2: y1 + uy * t_end,
                    color: color.clone(),
                    width_pt,
                });
                t += step;
                emitted += 1;
            }
        }
        BorderStyle::Dotted => {
            let dot = width_pt.max(0.8);
            let step = (dot * 2.4).max(2.2).max(len / MAX_LINE_SEGMENTS as f32);
            let mut t = 0.0_f32;
            let mut emitted = 0usize;
            while t < len && emitted < MAX_LINE_SEGMENTS {
                let t_end = (t + dot).min(len);
                out.push(DrawItem::Line {
                    x1: x1 + ux * t,
                    y1: y1 + uy * t,
                    x2: x1 + ux * t_end,
                    y2: y1 + uy * t_end,
                    color: color.clone(),
                    width_pt,
                });
                t += step;
                emitted += 1;
            }
        }
        BorderStyle::Double => {
            // Twin parallel lines of 1/3 thickness separated by 1/3 gap (min 0.45pt each).
            let sub_w = (width_pt / 3.0).max(0.45);
            let off = (width_pt * 0.33).max(sub_w);
            let nx = -uy * off;
            let ny = ux * off;
            for sign in [-1.0_f32, 1.0_f32] {
                out.push(DrawItem::Line {
                    x1: x1 + nx * sign,
                    y1: y1 + ny * sign,
                    x2: x2 + nx * sign,
                    y2: y2 + ny * sign,
                    color: color.clone(),
                    width_pt: sub_w,
                });
            }
        }
        BorderStyle::None => {}
    }
}

/// Emit an `Artifact`-tagged text decoration stroke (`underline` / `line-through` / vertical 傍線)
/// supporting CSS `text-decoration-style` (`solid`, `double`, `dotted`, `dashed`, `wavy`, JLREQ §3.3.10).
#[allow(clippy::too_many_arguments)]
pub(super) fn push_text_decoration_stroke(
    out: &mut Vec<TaggedDrawItem>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: &PaintColor,
    width_pt: f32,
    style: crate::style::TextDecorationStyle,
) {
    use crate::style::TextDecorationStyle;
    if width_pt <= 0.0 {
        return;
    }
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 0.01 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;
    match style {
        TextDecorationStyle::Solid => {
            out.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    color: color.clone(),
                    width_pt,
                },
            });
        }
        TextDecorationStyle::Double => {
            let sub_w = (width_pt * 0.85).clamp(0.35, 0.9);
            let off = (width_pt * 1.15).max(0.85);
            for sign in [-1.0_f32, 1.0_f32] {
                out.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1: x1 + nx * off * sign,
                        y1: y1 + ny * off * sign,
                        x2: x2 + nx * off * sign,
                        y2: y2 + ny * off * sign,
                        color: color.clone(),
                        width_pt: sub_w,
                    },
                });
            }
        }
        TextDecorationStyle::Dotted => {
            let dot = width_pt.max(0.75);
            let step = (dot * 2.5).max(2.0);
            let mut t = 0.0_f32;
            while t < len {
                let t_end = (t + dot).min(len);
                out.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1: x1 + ux * t,
                        y1: y1 + uy * t,
                        x2: x1 + ux * t_end,
                        y2: y1 + uy * t_end,
                        color: color.clone(),
                        width_pt,
                    },
                });
                t += step;
            }
        }
        TextDecorationStyle::Dashed => {
            let dash = (width_pt * 3.5).max(2.8);
            let gap = (width_pt * 2.0).max(1.8);
            let mut t = 0.0_f32;
            while t < len {
                let t_end = (t + dash).min(len);
                out.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1: x1 + ux * t,
                        y1: y1 + uy * t,
                        x2: x1 + ux * t_end,
                        y2: y1 + uy * t_end,
                        color: color.clone(),
                        width_pt,
                    },
                });
                t += dash + gap;
            }
        }
        TextDecorationStyle::Wavy => {
            let half_wl = (width_pt * 2.8).clamp(1.8, 3.6);
            let amp = (width_pt * 1.45).clamp(0.85, 2.0);
            let mut cmds = Vec::with_capacity(((len / half_wl) as usize).min(2048) + 2);
            cmds.push(PathCommand::MoveTo { x: x1, y: y1 });
            let mut t = 0.0_f32;
            let mut sign = 1.0_f32;
            let mut steps = 0usize;
            while t < len - 0.05 && steps < 2048 {
                let t_end = (t + half_wl).min(len);
                let seg = t_end - t;
                let a = amp * sign * (seg / half_wl);
                let t1 = t + seg * 0.33;
                let t2 = t + seg * 0.67;
                cmds.push(PathCommand::CubicTo {
                    cx1: x1 + ux * t1 + nx * a,
                    cy1: y1 + uy * t1 + ny * a,
                    cx2: x1 + ux * t2 + nx * a,
                    cy2: y1 + uy * t2 + ny * a,
                    x: x1 + ux * t_end,
                    y: y1 + uy * t_end,
                });
                t = t_end;
                sign = -sign;
                steps += 1;
            }
            out.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Path {
                    commands: cmds,
                    fill: None,
                    stroke: Some((color.clone(), width_pt)),
                },
            });
        }
    }
}

/// Build an exact cubic-Bezier rounded rectangle path supporting distinct per-corner radii
/// `[top_left, top_right, bottom_right, bottom_left]`.
pub(super) fn make_per_corner_rounded_path(
    rect: RectPt,
    radii_pt: [f32; 4],
    fill: Option<PaintColor>,
    stroke: Option<(PaintColor, f32)>,
) -> DrawItem {
    const K: f32 = 0.552_284_8;
    let max_r = (rect.w * 0.5).min(rect.h * 0.5).max(0.0);
    let tl = radii_pt[0].clamp(0.0, max_r);
    let tr = radii_pt[1].clamp(0.0, max_r);
    let br = radii_pt[2].clamp(0.0, max_r);
    let bl = radii_pt[3].clamp(0.0, max_r);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;

    let mut cmds = Vec::with_capacity(12);
    cmds.push(PathCommand::MoveTo { x: x0 + tl, y: y0 });
    cmds.push(PathCommand::LineTo { x: x1 - tr, y: y0 });
    if tr > 0.05 {
        cmds.push(PathCommand::CubicTo {
            cx1: x1 - tr * (1.0 - K),
            cy1: y0,
            cx2: x1,
            cy2: y0 + tr * (1.0 - K),
            x: x1,
            y: y0 + tr,
        });
    }
    cmds.push(PathCommand::LineTo { x: x1, y: y1 - br });
    if br > 0.05 {
        cmds.push(PathCommand::CubicTo {
            cx1: x1,
            cy1: y1 - br * (1.0 - K),
            cx2: x1 - br * (1.0 - K),
            cy2: y1,
            x: x1 - br,
            y: y1,
        });
    }
    cmds.push(PathCommand::LineTo { x: x0 + bl, y: y1 });
    if bl > 0.05 {
        cmds.push(PathCommand::CubicTo {
            cx1: x0 + bl * (1.0 - K),
            cy1: y1,
            cx2: x0,
            cy2: y1 - bl * (1.0 - K),
            x: x0,
            y: y1 - bl,
        });
    }
    cmds.push(PathCommand::LineTo { x: x0, y: y0 + tl });
    if tl > 0.05 {
        cmds.push(PathCommand::CubicTo {
            cx1: x0,
            cy1: y0 + tl * (1.0 - K),
            cx2: x0 + tl * (1.0 - K),
            cy2: y0,
            x: x0 + tl,
            y: y0,
        });
    }
    cmds.push(PathCommand::Close);
    DrawItem::Path {
        commands: cmds,
        fill,
        stroke,
    }
}

/// Emit deterministic box background, `background-image` (multi-layer `linear-gradient(...)` and/or
/// `url(data:...)`), per-corner rounded rectangles, and styled (`solid`/`dashed`/`dotted`/`double`) borders.
pub(super) fn make_box_chrome_items(
    rect: RectPt,
    radii_pt: [f32; 4],
    fill: Option<PaintColor>,
    background_image: Option<&str>,
    stroke: Option<(PaintColor, f32)>,
    border_style: crate::style::BorderStyle,
) -> Vec<DrawItem> {
    let bg = background_image.map(|image| BgImageSpec {
        image,
        size: None,
        position: None,
        repeat: None,
    });
    make_box_chrome_items_with_bg(rect, radii_pt, fill, bg, stroke, border_style)
}

/// Extended box chrome emitter supporting `background-size`, `background-position`, and `background-repeat`.
pub(super) fn make_box_chrome_items_with_bg(
    rect: RectPt,
    radii_pt: [f32; 4],
    fill: Option<PaintColor>,
    background: Option<BgImageSpec<'_>>,
    stroke: Option<(PaintColor, f32)>,
    border_style: crate::style::BorderStyle,
) -> Vec<DrawItem> {
    use crate::style::BorderStyle;

    let mut out = Vec::new();
    let uniform = (radii_pt[0] - radii_pt[1]).abs() < 0.05
        && (radii_pt[1] - radii_pt[2]).abs() < 0.05
        && (radii_pt[2] - radii_pt[3]).abs() < 0.05;
    let has_any_radius = radii_pt.iter().any(|&r| r > 0.05);
    let uniform_radius = if uniform {
        radii_pt[0]
    } else {
        radii_pt.iter().copied().fold(0.0_f32, f32::max)
    };

    let inline_stroke = if border_style == BorderStyle::Solid {
        stroke.clone()
    } else {
        None
    };

    if let Some(bg_spec) = background {
        // CSS painting order: background-color -> background-image -> border.
        if fill.is_some() {
            if uniform {
                out.push(make_rect_item(rect, radii_pt[0], fill, None));
            } else if has_any_radius {
                out.push(make_per_corner_rounded_path(rect, radii_pt, fill, None));
            } else {
                out.push(DrawItem::Rect {
                    rect,
                    fill,
                    stroke: None,
                });
            }
        }
        emit_css_background_image_in_box(&mut out, rect, uniform_radius, bg_spec);
        if inline_stroke.is_some() {
            if uniform {
                out.push(make_rect_item(rect, radii_pt[0], None, inline_stroke));
            } else if has_any_radius {
                out.push(make_per_corner_rounded_path(
                    rect,
                    radii_pt,
                    None,
                    inline_stroke,
                ));
            } else {
                out.push(DrawItem::Rect {
                    rect,
                    fill: None,
                    stroke: inline_stroke,
                });
            }
        }
    } else if fill.is_some() || inline_stroke.is_some() {
        if uniform {
            out.push(make_rect_item(rect, radii_pt[0], fill, inline_stroke));
        } else if has_any_radius {
            out.push(make_per_corner_rounded_path(
                rect,
                radii_pt,
                fill,
                inline_stroke,
            ));
        } else {
            out.push(DrawItem::Rect {
                rect,
                fill,
                stroke: inline_stroke,
            });
        }
    }

    if let Some((ref sc, sw)) = stroke
        && matches!(
            border_style,
            BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::Double
        )
        && sw > 0.0
    {
        let x0 = rect.x;
        let y0 = rect.y;
        let x1 = rect.x + rect.w;
        let y1 = rect.y + rect.h;
        push_styled_line(&mut out, x0, y0, x1, y0, sc, sw, border_style);
        push_styled_line(&mut out, x1, y0, x1, y1, sc, sw, border_style);
        push_styled_line(&mut out, x1, y1, x0, y1, sc, sw, border_style);
        push_styled_line(&mut out, x0, y1, x0, y0, sc, sw, border_style);
    }

    out
}

/// Split a CSS value on top-level commas (outside `(...)` and quoted strings).
pub(super) use crate::util::split_top_level_commas_non_empty as split_top_level_commas;

/// Effective uniform corner radius (`pt`) applied when clipping/stroking a replaced element.
pub(in crate::layout) fn effective_replaced_radius(style: &ComputedStyle) -> f32 {
    if style.border_radii_pt.iter().any(|&r| r > 0.05) {
        style
            .border_radii_pt
            .iter()
            .copied()
            .fold(0.0_f32, f32::max)
    } else {
        style.border_radius_pt.max(0.0)
    }
}

/// Parse a CSS `object-position` / `background-position` value into normalized `(px, py)` fractions
/// in `[0.0, 1.0]` (defaulting to centered `(0.5, 0.5)`).
pub(super) fn parse_object_position_frac(raw: Option<&str>) -> (f32, f32) {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (0.5, 0.5);
    };
    let tokens: Vec<String> = s
        .split_ascii_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let parse_pct = |tok: &str| -> Option<f32> {
        tok.strip_suffix('%')
            .and_then(|n| n.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map(|v| (v / 100.0).clamp(0.0, 1.0))
    };
    let mut px: Option<f32> = None;
    let mut py: Option<f32> = None;
    let mut positional: Vec<f32> = Vec::new();
    for tok in &tokens {
        match tok.as_str() {
            "left" => px = Some(0.0),
            "right" => px = Some(1.0),
            "top" => py = Some(0.0),
            "bottom" => py = Some(1.0),
            "center" => positional.push(0.5),
            _ => {
                if let Some(p) = parse_pct(tok) {
                    positional.push(p);
                }
            }
        }
    }
    for p in positional {
        if px.is_none() {
            px = Some(p);
        } else if py.is_none() {
            py = Some(p);
        }
    }
    (px.unwrap_or(0.5), py.unwrap_or(0.5))
}

/// Compute the aspect-preserving draw rectangle for `cover` (`fit_cover = true`) or `contain`
/// (`fit_cover = false`) inside `frame` using CSS position alignment `pos_raw`.
pub(super) fn compute_cover_or_contain_rect(
    frame: RectPt,
    iw: f32,
    ih: f32,
    fit_cover: bool,
    pos_raw: Option<&str>,
) -> RectPt {
    let safe_iw = iw.max(1.0);
    let safe_ih = ih.max(1.0);
    let scale = if fit_cover {
        (frame.w / safe_iw).max(frame.h / safe_ih)
    } else {
        (frame.w / safe_iw).min(frame.h / safe_ih)
    };
    let draw_w = (safe_iw * scale).max(1.0);
    let draw_h = (safe_ih * scale).max(1.0);
    let (px, py) = parse_object_position_frac(pos_raw);
    RectPt {
        x: frame.x + (frame.w - draw_w) * px,
        y: frame.y + (frame.h - draw_h) * py,
        w: draw_w,
        h: draw_h,
    }
}

/// Default `(accent_bar, background)` colors for canonical v2 callout tone classes when
/// author CSS does not specify explicit `border-inline-start-color` / `background-color`.
pub(in crate::layout) fn default_callout_chrome_colors(
    dom: &crate::dom::Dom,
    node: Option<crate::dom::NodeId>,
) -> Option<(PaintColor, PaintColor)> {
    let id = node?;
    if dom.has_class(id, "callout-caution") {
        Some((PaintColor::rgb(220, 38, 38), PaintColor::rgb(254, 242, 242)))
    } else if dom.has_class(id, "callout-warning") {
        Some((PaintColor::rgb(217, 119, 6), PaintColor::rgb(255, 251, 235)))
    } else if dom.has_class(id, "callout-important") {
        Some((
            PaintColor::rgb(124, 58, 237),
            PaintColor::rgb(245, 243, 255),
        ))
    } else if dom.has_class(id, "callout-tip") {
        Some((PaintColor::rgb(22, 163, 74), PaintColor::rgb(240, 253, 244)))
    } else if dom.has_class(id, "callout-note") {
        Some((PaintColor::rgb(37, 99, 235), PaintColor::rgb(242, 246, 253)))
    } else {
        None
    }
}
