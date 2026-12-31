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

/// Supported embedded raster image formats.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImageFormat {
    /// PNG bitmap.
    Png,
    /// JPEG bitmap.
    Jpeg,
    /// WebP bitmap.
    Webp,
}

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

fn is_horizontal_tb(wm: &crate::style::WritingMode) -> bool {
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

fn compact_context_snippet(text: &str, byte_offset: usize) -> String {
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
/// honoring `width` (`inline_size`), `min-width`, `max-width`, and `margin-left`/`margin-right` (`auto` centering).
pub(super) fn resolve_horizontal_box_bounds(
    style: &ComputedStyle,
    avail_x: f32,
    avail_w: f32,
) -> (f32, f32) {
    let fs = style.font_size_pt.clamp(6.0, 48.0);
    let safe_avail = avail_w.max(24.0);
    let ml_auto = matches!(style.margin.inline_start, LengthPercentage::Auto);
    let mr_auto = matches!(style.margin.inline_end, LengthPercentage::Auto);
    let ml_pt = style
        .margin
        .inline_start
        .to_pt(fs, 12.0, Some(safe_avail))
        .unwrap_or(0.0)
        .max(0.0);
    let mr_pt = style
        .margin
        .inline_end
        .to_pt(fs, 12.0, Some(safe_avail))
        .unwrap_or(0.0)
        .max(0.0);

    let mut w = style
        .inline_size
        .to_pt(fs, 12.0, Some(safe_avail))
        .unwrap_or_else(|| (safe_avail - ml_pt - mr_pt).max(24.0));
    if let Some(max_w) = style
        .max_inline_size
        .and_then(|lp| lp.to_pt(fs, 12.0, Some(safe_avail)))
    {
        w = w.min(max_w);
    }
    if let Some(min_w) = style
        .min_inline_size
        .and_then(|lp| lp.to_pt(fs, 12.0, Some(safe_avail)))
    {
        w = w.max(min_w);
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

fn scale_paint_alpha(paint: &mut PaintColor, opacity: f32) {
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
                if c.row >= g_start && c.row < g_end && c.row + c.rowspan > g_end {
                    g_end = (c.row + c.rowspan).min(row_count);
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
            top.1 += delta;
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

fn contains_replaced_depth(tree: &LogicalBoxTree, box_id: BoxId, depth: usize) -> bool {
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

fn append_plain_text_depth(tree: &LogicalBoxTree, box_id: BoxId, out: &mut String, depth: usize) {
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
    if width_pt <= 0.0 || style == BorderStyle::None {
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
    match style {
        BorderStyle::Solid => {
            out.push(DrawItem::Line {
                x1,
                y1,
                x2,
                y2,
                color: color.clone(),
                width_pt,
            });
        }
        BorderStyle::Dashed => {
            let dash = (width_pt * 3.5).max(3.0);
            let gap = (width_pt * 2.0).max(2.0);
            let mut t = 0.0_f32;
            while t < len {
                let t_end = (t + dash).min(len);
                out.push(DrawItem::Line {
                    x1: x1 + ux * t,
                    y1: y1 + uy * t,
                    x2: x1 + ux * t_end,
                    y2: y1 + uy * t_end,
                    color: color.clone(),
                    width_pt,
                });
                t += dash + gap;
            }
        }
        BorderStyle::Dotted => {
            let dot = width_pt.max(0.8);
            let step = (dot * 2.4).max(2.2);
            let mut t = 0.0_f32;
            while t < len {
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
fn make_per_corner_rounded_path(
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
    make_box_chrome_items_with_bg(
        rect,
        radii_pt,
        fill,
        background_image,
        None,
        None,
        stroke,
        border_style,
    )
}

/// Extended box chrome emitter supporting `background-size` and `background-position`.
#[allow(clippy::too_many_arguments)]
pub(super) fn make_box_chrome_items_with_bg(
    rect: RectPt,
    radii_pt: [f32; 4],
    fill: Option<PaintColor>,
    background_image: Option<&str>,
    background_size: Option<&str>,
    background_position: Option<&str>,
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

    if background_image.is_some() {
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
        if let Some(bg_img) = background_image {
            emit_css_background_image_in_box(
                &mut out,
                rect,
                uniform_radius,
                bg_img,
                background_size,
                background_position,
            );
        }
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
pub(super) fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    for (i, ch) in input.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let slice = input[start..i].trim();
                if !slice.is_empty() {
                    parts.push(slice);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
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

fn find_matching_paren(s: &str, open_paren_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (rel, ch) in s[open_paren_idx..].char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_paren_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

/// Emit one or more comma-separated CSS `background-image` layers (painted back-to-front per CSS
/// Backgrounds & Borders) clipped to `(rect, radius_pt)` when needed.
pub(super) fn emit_css_background_image_in_box(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    raw: &str,
    background_size: Option<&str>,
    background_position: Option<&str>,
) {
    if rect.w <= 0.5 || rect.h <= 0.5 {
        return;
    }
    let layers = split_top_level_commas(raw.trim());
    let size_layers: Vec<&str> = background_size
        .map(split_top_level_commas)
        .unwrap_or_default();
    let pos_layers: Vec<&str> = background_position
        .map(split_top_level_commas)
        .unwrap_or_default();

    // CSS paints background layers from last (bottom-most) to first (top-most).
    for (idx, layer) in layers.iter().enumerate().rev() {
        let layer_size = if size_layers.is_empty() {
            None
        } else {
            Some(size_layers[idx % size_layers.len()])
        };
        let layer_pos = if pos_layers.is_empty() {
            None
        } else {
            Some(pos_layers[idx % pos_layers.len()])
        };
        emit_single_background_layer(out, rect, radius_pt, layer, layer_size, layer_pos);
    }
}

fn emit_single_background_layer(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    layer: &str,
    background_size: Option<&str>,
    background_position: Option<&str>,
) {
    let trimmed = layer.trim();
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, is_radial, repeating) in [
        ("repeating-linear-gradient(", false, true),
        ("repeating-radial-gradient(", true, true),
        ("linear-gradient(", false, false),
        ("radial-gradient(", true, false),
    ] {
        if let Some(start) = lower.find(prefix) {
            let open_paren = start + prefix.len() - 1;
            if let Some(close_paren) = find_matching_paren(trimmed, open_paren) {
                let inner = &trimmed[open_paren + 1..close_paren];
                if is_radial {
                    emit_radial_gradient(out, rect, radius_pt, inner, repeating);
                } else {
                    emit_linear_gradient(out, rect, radius_pt, inner, repeating);
                }
                return;
            }
        }
    }
    if let Some(start) = lower.find("url(") {
        let open_paren = start + "url".len();
        if let Some(close_paren) = find_matching_paren(trimmed, open_paren) {
            let uri = trimmed[open_paren + 1..close_paren]
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            let bg_size_low = background_size.map(|s| s.trim().to_ascii_lowercase());
            let is_cover = bg_size_low.as_deref() == Some("cover");
            let is_contain = bg_size_low.as_deref() == Some("contain");
            match decode_image_data_uri(uri) {
                Some(DecodedImageData::Svg(svg_bytes)) => {
                    let draw_rect = if is_cover || is_contain {
                        if let Some((iw, ih)) = parse_svg_viewbox_or_dims(&svg_bytes) {
                            compute_cover_or_contain_rect(
                                rect,
                                iw,
                                ih,
                                is_cover,
                                background_position,
                            )
                        } else {
                            rect
                        }
                    } else {
                        rect
                    };
                    let needs_clip = radius_pt > 0.05 || is_cover;
                    if needs_clip {
                        out.push(DrawItem::ClipPush { rect, radius_pt });
                    }
                    out.push(DrawItem::Svg {
                        rect: draw_rect,
                        svg_bytes,
                    });
                    if needs_clip {
                        out.push(DrawItem::ClipPop);
                    }
                }
                Some(DecodedImageData::Raster(data, format)) => {
                    let draw_rect = if is_cover || is_contain {
                        if let Some((pw, ph)) = detect_raster_dimensions(&data, format) {
                            compute_cover_or_contain_rect(
                                rect,
                                pw as f32,
                                ph as f32,
                                is_cover,
                                background_position,
                            )
                        } else {
                            rect
                        }
                    } else {
                        rect
                    };
                    let needs_clip = radius_pt > 0.05 || is_cover;
                    if needs_clip {
                        out.push(DrawItem::ClipPush { rect, radius_pt });
                    }
                    out.push(DrawItem::RasterImage {
                        rect: draw_rect,
                        data,
                        format,
                    });
                    if needs_clip {
                        out.push(DrawItem::ClipPop);
                    }
                }
                None => {}
            }
        }
    }
}

fn parse_svg_viewbox_or_dims(svg_bytes: &[u8]) -> Option<(f32, f32)> {
    let text = std::str::from_utf8(svg_bytes).ok()?;
    if let Some(pos) = text.find("viewBox") {
        let rest = &text[pos..];
        let q_idx = rest.find(['"', '\''])?;
        let quote = rest.as_bytes()[q_idx] as char;
        let inner = &rest[q_idx + 1..];
        let end = inner.find(quote)?;
        let nums: Vec<f32> = inner[..end]
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return Some((nums[2], nums[3]));
        }
    }
    None
}

fn parse_gradient_angle_rad(token: &str, w: f32, h: f32) -> Option<f32> {
    let low = token.trim().to_ascii_lowercase();
    if let Some(dir) = low.strip_prefix("to ") {
        let mut dx = 0.0_f32;
        let mut dy = 0.0_f32;
        for word in dir.split_ascii_whitespace() {
            match word {
                "top" => dy = -1.0,
                "bottom" => dy = 1.0,
                "left" => dx = -1.0,
                "right" => dx = 1.0,
                _ => return None,
            }
        }
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        // CSS Images 3: corner-to-corner gradient line is perpendicular to the opposite diagonal.
        let vx = dx * h.max(1.0);
        let vy = dy * w.max(1.0);
        return Some(vx.atan2(-vy));
    }
    if let Some(deg_s) = low.strip_suffix("deg")
        && let Ok(deg) = deg_s.trim().parse::<f32>()
        && deg.is_finite()
    {
        return Some(deg.to_radians());
    }
    if let Some(rad_s) = low.strip_suffix("rad")
        && let Ok(rad) = rad_s.trim().parse::<f32>()
        && rad.is_finite()
    {
        return Some(rad);
    }
    if let Some(turn_s) = low.strip_suffix("turn")
        && let Ok(turns) = turn_s.trim().parse::<f32>()
        && turns.is_finite()
    {
        return Some(turns * std::f32::consts::TAU);
    }
    if let Some(grad_s) = low.strip_suffix("grad")
        && let Ok(grad) = grad_s.trim().parse::<f32>()
        && grad.is_finite()
    {
        return Some(grad * (std::f32::consts::PI / 200.0));
    }
    None
}

fn parse_gradient_stop_offset(tok: &str, grad_len: f32) -> Option<f32> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        return pct
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v / 100.0);
    }
    if grad_len > 0.0
        && let Some(lp) = parse_length_percentage(t)
        && let Some(pt) = lp.to_pt(12.0, 12.0, Some(grad_len))
    {
        return Some(pt / grad_len);
    }
    None
}

fn parse_gradient_stops(parts: &[&str], grad_len: f32, repeating: bool) -> Vec<GradientStop> {
    let mut raw_stops: Vec<(PaintColor, Option<f32>)> = Vec::new();
    for p in parts {
        let p = p.trim();
        let (color_tok, rest) = if let Some(open) = p.find('(')
            && let Some(close) = find_matching_paren(p, open)
        {
            (&p[..=close], p[close + 1..].trim())
        } else {
            match p.split_once(char::is_whitespace) {
                Some((head, tail)) => (head.trim(), tail.trim()),
                None => (p, ""),
            }
        };
        let Some(paint) = parse_css_paint_color(color_tok) else {
            continue;
        };
        let offsets: Vec<f32> = rest
            .split_ascii_whitespace()
            .filter_map(|t| parse_gradient_stop_offset(t, grad_len))
            .collect();
        if offsets.is_empty() {
            raw_stops.push((paint, None));
        } else {
            for off in offsets {
                raw_stops.push((paint.clone(), Some(off)));
            }
        }
    }
    if raw_stops.len() < 2 {
        return Vec::new();
    }

    // CSS Images 3 color-stop position fixup.
    if raw_stops[0].1.is_none() {
        raw_stops[0].1 = Some(0.0);
    }
    let last_idx = raw_stops.len() - 1;
    if raw_stops[last_idx].1.is_none() {
        raw_stops[last_idx].1 = Some(1.0);
    }
    let mut max_seen = f32::NEG_INFINITY;
    for (_, off) in &mut raw_stops {
        if let Some(v) = off {
            let clamped = v.clamp(0.0, 1.0);
            if clamped < max_seen {
                *v = max_seen;
            } else {
                *v = clamped;
                max_seen = clamped;
            }
        }
    }
    let mut i = 0usize;
    while i < raw_stops.len() {
        if raw_stops[i].1.is_none() {
            let prev_idx = i.saturating_sub(1);
            let prev_off = raw_stops[prev_idx].1.unwrap_or(0.0);
            let mut next_idx = i + 1;
            while next_idx < raw_stops.len() && raw_stops[next_idx].1.is_none() {
                next_idx += 1;
            }
            let next_off = raw_stops
                .get(next_idx)
                .and_then(|s| s.1)
                .unwrap_or(1.0)
                .max(prev_off);
            let span = (next_idx - prev_idx) as f32;
            for (k, stop) in raw_stops[prev_idx + 1..next_idx].iter_mut().enumerate() {
                let frac = (k + 1) as f32 / span;
                stop.1 = Some((prev_off + (next_off - prev_off) * frac).clamp(0.0, 1.0));
            }
            i = next_idx;
        } else {
            i += 1;
        }
    }

    let make_stop = |paint: PaintColor, offset: f32| -> GradientStop {
        let color = paint.to_rgba_fallback();
        let preserve = match paint {
            PaintColor::Rgba(_) => None,
            other => Some(other),
        };
        GradientStop {
            offset: offset.clamp(0.0, 1.0),
            color,
            paint: preserve,
        }
    };

    let base_stops: Vec<(PaintColor, f32)> = raw_stops
        .into_iter()
        .map(|(p, o)| (p, o.unwrap_or(0.0).clamp(0.0, 1.0)))
        .collect();

    if repeating {
        let first_off = base_stops.first().map_or(0.0, |s| s.1);
        let last_off = base_stops.last().map_or(1.0, |s| s.1);
        let period = last_off - first_off;
        if period > 0.01 && period < 0.999 {
            let mut unrolled = Vec::new();
            const MAX_REPEATING_STOPS: usize = 64;
            let mut cycle = 0usize;
            while cycle < 32 && unrolled.len() < MAX_REPEATING_STOPS {
                let base_shift = cycle as f32 * period - first_off;
                let mut any_in_range = false;
                for (paint, off) in &base_stops {
                    let pos = off + base_shift;
                    if (-0.001..=1.001).contains(&pos) && unrolled.len() < MAX_REPEATING_STOPS {
                        unrolled.push(make_stop(paint.clone(), pos));
                        any_in_range = true;
                    }
                }
                if !any_in_range && base_shift > 1.0 {
                    break;
                }
                cycle += 1;
            }
            if unrolled.len() >= 2 {
                return unrolled;
            }
        }
    }

    base_stops
        .into_iter()
        .map(|(paint, off)| make_stop(paint, off))
        .collect()
}

fn emit_linear_gradient(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    inner: &str,
    repeating: bool,
) {
    let parts = split_top_level_commas(inner);
    if parts.len() < 2 {
        return;
    }

    let (angle_rad, color_start_idx) =
        if let Some(rad) = parse_gradient_angle_rad(parts[0], rect.w, rect.h) {
            (rad, 1usize)
        } else {
            // Default CSS `linear-gradient(...)` direction is `to bottom` (`180deg`).
            (std::f32::consts::PI, 0usize)
        };

    // CSS gradient vector: 0deg points up `(0, -1)`, 90deg right `(1, 0)`, 180deg down `(0, 1)`.
    let ux = angle_rad.sin();
    let uy = -angle_rad.cos();
    let half_len = 0.5 * (rect.w * ux.abs() + rect.h * uy.abs());
    let grad_len = (half_len * 2.0).max(1.0);
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let x1 = cx - ux * half_len;
    let y1 = cy - uy * half_len;
    let x2 = cx + ux * half_len;
    let y2 = cy + uy * half_len;

    let stops = parse_gradient_stops(&parts[color_start_idx..], grad_len, repeating);
    if stops.len() < 2 {
        return;
    }

    out.push(DrawItem::LinearGradient {
        rect,
        radius_pt,
        x1,
        y1,
        x2,
        y2,
        stops,
    });
}

fn parse_pos_coord(tok: &str, origin: f32, extent: f32, is_x: bool) -> Option<f32> {
    let low = tok.trim().to_ascii_lowercase();
    match (is_x, low.as_str()) {
        (true, "left") | (false, "top") => Some(origin),
        (_, "center") => Some(origin + extent * 0.5),
        (true, "right") | (false, "bottom") => Some(origin + extent),
        _ => {
            if let Some(pct) = low.strip_suffix('%') {
                pct.trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .map(|p| origin + extent * (p / 100.0))
            } else {
                parse_length_percentage(&low)
                    .and_then(|lp| lp.to_pt(12.0, 12.0, Some(extent)))
                    .map(|pt| origin + pt)
            }
        }
    }
}

fn emit_radial_gradient(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    inner: &str,
    repeating: bool,
) {
    let parts = split_top_level_commas(inner);
    if parts.len() < 2 || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }

    let first = parts[0].trim();
    let first_low = first.to_ascii_lowercase();
    let first_is_header =
        parse_css_paint_color(first.split_ascii_whitespace().next().unwrap_or("")).is_none()
            && !first_low.starts_with("rgb")
            && !first_low.starts_with("hsl")
            && !first_low.starts_with("device-cmyk")
            && !first_low.starts_with("-sorane-spot");

    let mut cx = rect.x + rect.w * 0.5;
    let mut cy = rect.y + rect.h * 0.5;
    let mut size_kw = "farthest-corner";
    let mut explicit_r: Option<f32> = None;

    let color_start_idx = if first_is_header {
        let (shape_part, pos_part) = if let Some(idx) = first_low.find(" at ") {
            (&first[..idx], Some(first[idx + 4..].trim()))
        } else if let Some(rest) = first_low.strip_prefix("at ") {
            ("", Some(rest.trim()))
        } else {
            (first, None)
        };
        if let Some(pos) = pos_part {
            let toks: Vec<&str> = pos.split_ascii_whitespace().collect();
            if let Some(t0) = toks.first()
                && let Some(x) = parse_pos_coord(t0, rect.x, rect.w, true)
            {
                cx = x;
            }
            if let Some(t1) = toks.get(1)
                && let Some(y) = parse_pos_coord(t1, rect.y, rect.h, false)
            {
                cy = y;
            }
        }
        for tok in shape_part.split_ascii_whitespace() {
            let low = tok.to_ascii_lowercase();
            match low.as_str() {
                "closest-side" => size_kw = "closest-side",
                "farthest-side" => size_kw = "farthest-side",
                "closest-corner" => size_kw = "closest-corner",
                "farthest-corner" => size_kw = "farthest-corner",
                "circle" | "ellipse" => {}
                _ => {
                    if let Some(lp) = parse_length_percentage(&low)
                        && let Some(pt) = lp.to_pt(12.0, 12.0, Some(rect.w.max(rect.h)))
                        && pt > 0.0
                    {
                        explicit_r = Some(pt);
                    }
                }
            }
        }
        1usize
    } else {
        0usize
    };

    let dx_left = (cx - rect.x).abs();
    let dx_right = (rect.x + rect.w - cx).abs();
    let dy_top = (cy - rect.y).abs();
    let dy_bot = (rect.y + rect.h - cy).abs();
    let cr = explicit_r
        .unwrap_or_else(|| match size_kw {
            "closest-side" => dx_left.min(dx_right).min(dy_top).min(dy_bot),
            "farthest-side" => dx_left.max(dx_right).max(dy_top).max(dy_bot),
            "closest-corner" => dx_left.min(dx_right).hypot(dy_top.min(dy_bot)),
            _ => dx_left.max(dx_right).hypot(dy_top.max(dy_bot)),
        })
        .max(1.0);

    let stops = parse_gradient_stops(&parts[color_start_idx..], cr, repeating);
    if stops.len() < 2 {
        return;
    }

    out.push(DrawItem::RadialGradient {
        rect,
        radius_pt,
        fx: cx,
        fy: cy,
        fr: 0.0,
        cx,
        cy,
        cr,
        stops,
    });
}

#[derive(Debug, Clone)]
struct ParsedBoxShadow {
    inset: bool,
    offset_x: f32,
    offset_y: f32,
    blur: f32,
    spread: f32,
    color: PaintColor,
}

fn tokenize_css_top_level(raw: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&raw[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&raw[s..]);
    }
    tokens
}

fn parse_box_shadows(raw: &str, fs: f32) -> Vec<ParsedBoxShadow> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut shadows = Vec::new();
    for layer in split_top_level_commas(trimmed).into_iter().take(8) {
        let mut inset = false;
        let mut lengths: Vec<f32> = Vec::new();
        let mut color: Option<PaintColor> = None;
        for tok in tokenize_css_top_level(layer) {
            if tok.eq_ignore_ascii_case("inset") {
                inset = true;
            } else if let Some(pt) = parse_length_percentage(tok)
                .and_then(|l| l.to_pt(fs, 12.0, None))
                .filter(|v| v.is_finite())
            {
                lengths.push(pt);
            } else if color.is_none()
                && let Some(c) = parse_css_paint_color(tok)
            {
                color = Some(c);
            }
        }
        if lengths.len() >= 2 {
            let color = color.unwrap_or(PaintColor::Rgba(ColorRgba {
                r: 0,
                g: 0,
                b: 0,
                a: 72,
            }));
            shadows.push(ParsedBoxShadow {
                inset,
                offset_x: lengths[0].clamp(-144.0, 144.0),
                offset_y: lengths[1].clamp(-144.0, 144.0),
                blur: lengths.get(2).copied().unwrap_or(0.0).clamp(0.0, 96.0),
                spread: lengths.get(3).copied().unwrap_or(0.0).clamp(-72.0, 72.0),
                color,
            });
        }
    }
    shadows
}

fn with_scaled_alpha(paint: &PaintColor, scale: f32) -> PaintColor {
    let mut cloned = paint.clone();
    scale_paint_alpha(&mut cloned, scale.clamp(0.0, 1.0));
    cloned
}

/// Emit deterministic vector outer drop shadows from CSS `box-shadow` before the box background.
pub(super) fn emit_box_drop_shadows(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    raw_shadow: Option<&str>,
    fs: f32,
) {
    let Some(raw) = raw_shadow else {
        return;
    };
    let shadows = parse_box_shadows(raw, fs);
    // CSS paints comma-separated shadows back-to-front (last shadow at the bottom).
    for sh in shadows.iter().rev().filter(|s| !s.inset) {
        let base_w = rect.w + 2.0 * sh.spread;
        let base_h = rect.h + 2.0 * sh.spread;
        if base_w <= 0.1 || base_h <= 0.1 {
            continue;
        }
        let base_x = rect.x + sh.offset_x - sh.spread;
        let base_y = rect.y + sh.offset_y - sh.spread;
        let base_r = (radius_pt + sh.spread).max(0.0);
        if sh.blur <= 0.25 {
            out.push(make_rect_item(
                RectPt {
                    x: base_x,
                    y: base_y,
                    w: base_w,
                    h: base_h,
                },
                base_r,
                Some(sh.color.clone()),
                None,
            ));
        } else {
            // Deterministic 6-shell concentric Gaussian-weighted vector blur approximation.
            const SHELLS: usize = 6;
            const WEIGHTS: [f32; SHELLS] = [0.06, 0.10, 0.15, 0.20, 0.24, 0.25];
            for (idx, &w_share) in WEIGHTS.iter().enumerate() {
                let frac = 1.0 - (idx as f32) / (SHELLS as f32);
                let expand = sh.blur * 0.75 * frac;
                let shell_rect = RectPt {
                    x: base_x - expand,
                    y: base_y - expand,
                    w: base_w + 2.0 * expand,
                    h: base_h + 2.0 * expand,
                };
                let shell_r = (base_r + expand * 0.75).max(0.0);
                // Compound alpha factor chosen so the core approaches `sh.color.alpha()`.
                let shell_color = with_scaled_alpha(&sh.color, w_share * 0.95);
                out.push(make_rect_item(shell_rect, shell_r, Some(shell_color), None));
            }
        }
    }
}

/// Emit deterministic vector `inset` shadows from CSS `box-shadow` clipped inside the box.
pub(super) fn emit_box_inset_shadows(
    out: &mut Vec<DrawItem>,
    rect: RectPt,
    radius_pt: f32,
    raw_shadow: Option<&str>,
    fs: f32,
) {
    let Some(raw) = raw_shadow else {
        return;
    };
    let shadows: Vec<ParsedBoxShadow> = parse_box_shadows(raw, fs)
        .into_iter()
        .filter(|s| s.inset)
        .collect();
    if shadows.is_empty() || rect.w <= 0.5 || rect.h <= 0.5 {
        return;
    }
    out.push(DrawItem::ClipPush { rect, radius_pt });
    for sh in shadows.iter().rev() {
        let band = (sh.spread.max(0.0) + sh.blur * 0.65 + sh.offset_x.abs().max(sh.offset_y.abs()))
            .clamp(0.75, rect.w.min(rect.h) * 0.45);
        let steps = if sh.blur > 0.25 { 4usize } else { 1usize };
        for s in 0..steps {
            let frac = (s as f32 + 1.0) / (steps as f32);
            let sw = (band / steps as f32).max(0.5);
            let inset_off = sw * (s as f32 + 0.5);
            let ir = RectPt {
                x: rect.x + inset_off + sh.offset_x * 0.25,
                y: rect.y + inset_off + sh.offset_y * 0.25,
                w: (rect.w - 2.0 * inset_off).max(0.5),
                h: (rect.h - 2.0 * inset_off).max(0.5),
            };
            let alpha_scale = if steps == 1 {
                1.0
            } else {
                (1.0 - frac * 0.72) * 0.45
            };
            let col = with_scaled_alpha(&sh.color, alpha_scale);
            out.push(make_rect_item(
                ir,
                (radius_pt - inset_off).max(0.0),
                None,
                Some((col, sw)),
            ));
        }
    }
    out.push(DrawItem::ClipPop);
}

fn mat_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    // Row-major `[sx, ky, kx, sy, tx, ty]` where `x' = sx*x + kx*y + tx`, `y' = ky*x + sy*y + ty`.
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn parse_css_angle_rad(raw: &str) -> Option<f32> {
    let low = raw.trim().to_ascii_lowercase();
    if let Some(deg) = low.strip_suffix("deg") {
        deg.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(f32::to_radians)
    } else if let Some(rad) = low.strip_suffix("rad") {
        rad.trim().parse::<f32>().ok().filter(|v| v.is_finite())
    } else if let Some(turn) = low.strip_suffix("turn") {
        turn.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|t| t * std::f32::consts::TAU)
    } else if let Some(grad) = low.strip_suffix("grad") {
        grad.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|g| g * std::f32::consts::PI / 200.0)
    } else if low == "0" {
        Some(0.0)
    } else {
        None
    }
}

/// Parse CSS 2D `transform` + optional `transform-origin` relative to `rect` into a row-major
/// `[sx, ky, kx, sy, tx, ty]` affine matrix suitable for [`DrawItem::TransformPush`].
pub(super) fn parse_css_transform_matrix(
    raw_transform: &str,
    raw_origin: Option<&str>,
    rect: RectPt,
    fs: f32,
) -> Option<[f32; 6]> {
    let s = raw_transform.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut m = [1.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut any = false;
    let mut idx = 0usize;
    let bytes = s.as_bytes();
    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let open = s[idx..].find('(').map(|o| idx + o)?;
        let close = find_matching_paren(s, open)?;
        let fname = s[idx..open].trim().to_ascii_lowercase();
        let args_str = &s[open + 1..close];
        let args: Vec<&str> = args_str
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        let fn_mat = match fname.as_str() {
            "translate" => {
                let tx = args
                    .first()
                    .and_then(|a| parse_length_percentage(a)?.to_pt(fs, 12.0, Some(rect.w)))?;
                let ty = args
                    .get(1)
                    .and_then(|a| parse_length_percentage(a)?.to_pt(fs, 12.0, Some(rect.h)))
                    .unwrap_or(0.0);
                Some([1.0, 0.0, 0.0, 1.0, tx, ty])
            }
            "translatex" => {
                let tx = args
                    .first()
                    .and_then(|a| parse_length_percentage(a)?.to_pt(fs, 12.0, Some(rect.w)))?;
                Some([1.0, 0.0, 0.0, 1.0, tx, 0.0])
            }
            "translatey" => {
                let ty = args
                    .first()
                    .and_then(|a| parse_length_percentage(a)?.to_pt(fs, 12.0, Some(rect.h)))?;
                Some([1.0, 0.0, 0.0, 1.0, 0.0, ty])
            }
            "rotate" => {
                let rad = args.first().and_then(|a| parse_css_angle_rad(a))?;
                let (sin_a, cos_a) = rad.sin_cos();
                Some([cos_a, sin_a, -sin_a, cos_a, 0.0, 0.0])
            }
            "scale" => {
                let sx = args
                    .first()
                    .and_then(|a| a.parse::<f32>().ok())
                    .filter(|v| v.is_finite())?;
                let sy = args
                    .get(1)
                    .and_then(|a| a.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or(sx);
                Some([sx, 0.0, 0.0, sy, 0.0, 0.0])
            }
            "scalex" => {
                let sx = args
                    .first()
                    .and_then(|a| a.parse::<f32>().ok())
                    .filter(|v| v.is_finite())?;
                Some([sx, 0.0, 0.0, 1.0, 0.0, 0.0])
            }
            "scaley" => {
                let sy = args
                    .first()
                    .and_then(|a| a.parse::<f32>().ok())
                    .filter(|v| v.is_finite())?;
                Some([1.0, 0.0, 0.0, sy, 0.0, 0.0])
            }
            "skew" => {
                let ax = args.first().and_then(|a| parse_css_angle_rad(a))?;
                let ay = args
                    .get(1)
                    .and_then(|a| parse_css_angle_rad(a))
                    .unwrap_or(0.0);
                Some([1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0])
            }
            "skewx" => {
                let ax = args.first().and_then(|a| parse_css_angle_rad(a))?;
                Some([1.0, 0.0, ax.tan(), 1.0, 0.0, 0.0])
            }
            "skewy" => {
                let ay = args.first().and_then(|a| parse_css_angle_rad(a))?;
                Some([1.0, ay.tan(), 0.0, 1.0, 0.0, 0.0])
            }
            "matrix" if args.len() == 6 => {
                let nums: Option<Vec<f32>> = args
                    .iter()
                    .map(|a| a.parse::<f32>().ok().filter(|v| v.is_finite()))
                    .collect();
                nums.map(|v| [v[0], v[1], v[2], v[3], v[4], v[5]])
            }
            _ => None,
        };
        if let Some(fm) = fn_mat {
            m = mat_mul(m, fm);
            any = true;
        }
        idx = close + 1;
    }
    if !any {
        return None;
    }
    let det = m[0] * m[3] - m[1] * m[2];
    if !det.is_finite() || det.abs() < 1e-6 || m.iter().any(|v| !v.is_finite()) {
        return None;
    }

    // Resolve `transform-origin` (CSS default: `50% 50%` of the element's border box).
    let mut ox = rect.x + rect.w * 0.5;
    let mut oy = rect.y + rect.h * 0.5;
    if let Some(orig) = raw_origin {
        let toks: Vec<&str> = orig.split_ascii_whitespace().collect();
        if let Some(t0) = toks.first()
            && let Some(x) = parse_pos_coord(t0, rect.x, rect.w, true)
        {
            ox = x;
        }
        if let Some(t1) = toks.get(1)
            && let Some(y) = parse_pos_coord(t1, rect.y, rect.h, false)
        {
            oy = y;
        }
    }
    let shifted = mat_mul(
        [1.0, 0.0, 0.0, 1.0, ox, oy],
        mat_mul(m, [1.0, 0.0, 0.0, 1.0, -ox, -oy]),
    );
    // Skip exact identity matrices.
    if (shifted[0] - 1.0).abs() < 1e-5
        && shifted[1].abs() < 1e-5
        && shifted[2].abs() < 1e-5
        && (shifted[3] - 1.0).abs() < 1e-5
        && shifted[4].abs() < 1e-5
        && shifted[5].abs() < 1e-5
    {
        return None;
    }
    Some(shifted)
}

fn push_ellipse_path_commands(out: &mut Vec<PathCommand>, cx: f32, cy: f32, rx: f32, ry: f32) {
    const KAPPA: f32 = 0.552_284_8;
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    out.push(PathCommand::MoveTo { x: cx + rx, y: cy });
    out.push(PathCommand::CubicTo {
        cx1: cx + rx,
        cy1: cy + ky,
        cx2: cx + kx,
        cy2: cy + ry,
        x: cx,
        y: cy + ry,
    });
    out.push(PathCommand::CubicTo {
        cx1: cx - kx,
        cy1: cy + ry,
        cx2: cx - rx,
        cy2: cy + ky,
        x: cx - rx,
        y: cy,
    });
    out.push(PathCommand::CubicTo {
        cx1: cx - rx,
        cy1: cy - ky,
        cx2: cx - kx,
        cy2: cy - ry,
        x: cx,
        y: cy - ry,
    });
    out.push(PathCommand::CubicTo {
        cx1: cx + kx,
        cy1: cy - ry,
        cx2: cx + rx,
        cy2: cy - ky,
        x: cx + rx,
        y: cy,
    });
    out.push(PathCommand::Close);
}

fn push_rounded_rect_path_commands(out: &mut Vec<PathCommand>, rect: RectPt, radius_pt: f32) {
    let r = radius_pt.clamp(0.0, (rect.w * 0.5).min(rect.h * 0.5));
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;
    if r <= 0.05 {
        out.push(PathCommand::MoveTo { x: x0, y: y0 });
        out.push(PathCommand::LineTo { x: x1, y: y0 });
        out.push(PathCommand::LineTo { x: x1, y: y1 });
        out.push(PathCommand::LineTo { x: x0, y: y1 });
        out.push(PathCommand::Close);
        return;
    }
    const KAPPA: f32 = 0.552_284_8;
    let k = r * KAPPA;
    out.push(PathCommand::MoveTo { x: x0 + r, y: y0 });
    out.push(PathCommand::LineTo { x: x1 - r, y: y0 });
    out.push(PathCommand::CubicTo {
        cx1: x1 - r + k,
        cy1: y0,
        cx2: x1,
        cy2: y0 + r - k,
        x: x1,
        y: y0 + r,
    });
    out.push(PathCommand::LineTo { x: x1, y: y1 - r });
    out.push(PathCommand::CubicTo {
        cx1: x1,
        cy1: y1 - r + k,
        cx2: x1 - r + k,
        cy2: y1,
        x: x1 - r,
        y: y1,
    });
    out.push(PathCommand::LineTo { x: x0 + r, y: y1 });
    out.push(PathCommand::CubicTo {
        cx1: x0 + r - k,
        cy1: y1,
        cx2: x0,
        cy2: y1 - r + k,
        x: x0,
        y: y1 - r,
    });
    out.push(PathCommand::LineTo { x: x0, y: y0 + r });
    out.push(PathCommand::CubicTo {
        cx1: x0,
        cy1: y0 + r - k,
        cx2: x0 + r - k,
        cy2: y0,
        x: x0 + r,
        y: y0,
    });
    out.push(PathCommand::Close);
}

fn parse_clip_position(tokens: &[&str], rect: RectPt) -> (f32, f32) {
    let mut cx = rect.x + rect.w * 0.5;
    let mut cy = rect.y + rect.h * 0.5;
    match tokens.len() {
        1 => {
            let low = tokens[0].to_ascii_lowercase();
            if matches!(low.as_str(), "top" | "bottom") {
                if let Some(y) = parse_pos_coord(tokens[0], rect.y, rect.h, false) {
                    cy = y;
                }
            } else if let Some(x) = parse_pos_coord(tokens[0], rect.x, rect.w, true) {
                cx = x;
            }
        }
        n if n >= 2 => {
            if let Some(x) = parse_pos_coord(tokens[0], rect.x, rect.w, true) {
                cx = x;
            }
            if let Some(y) = parse_pos_coord(tokens[1], rect.y, rect.h, false) {
                cy = y;
            }
        }
        _ => {}
    }
    (cx, cy)
}

/// Parse CSS `clip-path` basic shapes (`inset()`, `circle()`, `ellipse()`, `polygon()`) relative
/// to `rect`, returning `(commands, even_odd)` for [`DrawItem::ClipPathPush`].
pub(super) fn parse_css_clip_path(
    raw: &str,
    rect: RectPt,
    fs: f32,
) -> Option<(Vec<PathCommand>, bool)> {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let open = s.find('(')?;
    let close = find_matching_paren(s, open)?;
    let fname = s[..open].trim().to_ascii_lowercase();
    let args = s[open + 1..close].trim();

    match fname.as_str() {
        "inset" => {
            let toks = tokenize_css_top_level(args);
            let round_pos = toks.iter().position(|t| t.eq_ignore_ascii_case("round"));
            let inset_toks = round_pos.map_or(&toks[..], |p| &toks[..p]);
            let mut vals: Vec<(f32, f32)> = Vec::new();
            for t in inset_toks.iter().take(4) {
                let lp = parse_length_percentage(t)?;
                let v_h = lp.to_pt(fs, 12.0, Some(rect.h))?;
                let v_w = lp.to_pt(fs, 12.0, Some(rect.w))?;
                if !v_h.is_finite() || !v_w.is_finite() {
                    return None;
                }
                vals.push((v_h, v_w));
            }
            if vals.is_empty() {
                return None;
            }
            let (top, right, bottom, left) = match vals.len() {
                1 => (vals[0].0, vals[0].1, vals[0].0, vals[0].1),
                2 => (vals[0].0, vals[1].1, vals[0].0, vals[1].1),
                3 => (vals[0].0, vals[1].1, vals[2].0, vals[1].1),
                _ => (vals[0].0, vals[1].1, vals[2].0, vals[3].1),
            };
            let w = (rect.w - left - right).max(0.0);
            let h = (rect.h - top - bottom).max(0.0);
            if w <= 0.05 || h <= 0.05 {
                return None;
            }
            let radius = round_pos
                .and_then(|p| toks.get(p + 1))
                .and_then(|t| parse_length_percentage(t)?.to_pt(fs, 12.0, Some(w.min(h))))
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(0.0);
            let mut cmds = Vec::with_capacity(12);
            push_rounded_rect_path_commands(
                &mut cmds,
                RectPt {
                    x: rect.x + left,
                    y: rect.y + top,
                    w,
                    h,
                },
                radius,
            );
            Some((cmds, false))
        }
        "circle" => {
            let toks = tokenize_css_top_level(args);
            let at_pos = toks.iter().position(|t| t.eq_ignore_ascii_case("at"));
            let rad_toks = at_pos.map_or(&toks[..], |p| &toks[..p]);
            let pos_toks = at_pos.map_or(&[][..], |p| &toks[p + 1..]);
            let (cx, cy) = parse_clip_position(pos_toks, rect);
            let dx_min = (cx - rect.x).abs().min((rect.x + rect.w - cx).abs());
            let dy_min = (cy - rect.y).abs().min((rect.y + rect.h - cy).abs());
            let dx_max = (cx - rect.x).abs().max((rect.x + rect.w - cx).abs());
            let dy_max = (cy - rect.y).abs().max((rect.y + rect.h - cy).abs());
            let diag_ref =
                (rect.w * rect.w + rect.h * rect.h).sqrt() * std::f32::consts::FRAC_1_SQRT_2;
            let r = match rad_toks.first().map(|s| s.to_ascii_lowercase()).as_deref() {
                None | Some("closest-side") => dx_min.min(dy_min),
                Some("farthest-side") => dx_max.max(dy_max),
                Some(_) => parse_length_percentage(rad_toks[0])?.to_pt(fs, 12.0, Some(diag_ref))?,
            };
            if !r.is_finite() || r <= 0.05 {
                return None;
            }
            let mut cmds = Vec::with_capacity(6);
            push_ellipse_path_commands(&mut cmds, cx, cy, r, r);
            Some((cmds, false))
        }
        "ellipse" => {
            let toks = tokenize_css_top_level(args);
            let at_pos = toks.iter().position(|t| t.eq_ignore_ascii_case("at"));
            let rad_toks = at_pos.map_or(&toks[..], |p| &toks[..p]);
            let pos_toks = at_pos.map_or(&[][..], |p| &toks[p + 1..]);
            let (cx, cy) = parse_clip_position(pos_toks, rect);
            let dx_min = (cx - rect.x).abs().min((rect.x + rect.w - cx).abs());
            let dy_min = (cy - rect.y).abs().min((rect.y + rect.h - cy).abs());
            let dx_max = (cx - rect.x).abs().max((rect.x + rect.w - cx).abs());
            let dy_max = (cy - rect.y).abs().max((rect.y + rect.h - cy).abs());
            let parse_axis =
                |tok: Option<&&str>, min_d: f32, max_d: f32, extent: f32| -> Option<f32> {
                    match tok.map(|t| t.to_ascii_lowercase()).as_deref() {
                        None | Some("closest-side") => Some(min_d),
                        Some("farthest-side") => Some(max_d),
                        Some(_) => parse_length_percentage(tok?)?.to_pt(fs, 12.0, Some(extent)),
                    }
                };
            let rx = parse_axis(rad_toks.first(), dx_min, dx_max, rect.w)?;
            let ry = parse_axis(rad_toks.get(1), dy_min, dy_max, rect.h)?;
            if !rx.is_finite() || !ry.is_finite() || rx <= 0.05 || ry <= 0.05 {
                return None;
            }
            let mut cmds = Vec::with_capacity(6);
            push_ellipse_path_commands(&mut cmds, cx, cy, rx, ry);
            Some((cmds, false))
        }
        "polygon" => {
            let parts = split_top_level_commas(args);
            let mut even_odd = false;
            let mut start_idx = 0usize;
            if let Some(first) = parts.first() {
                let low = first.trim().to_ascii_lowercase();
                if low == "evenodd" {
                    even_odd = true;
                    start_idx = 1;
                } else if low == "nonzero" {
                    start_idx = 1;
                }
            }
            let mut pts: Vec<(f32, f32)> = Vec::new();
            for pair in parts.iter().skip(start_idx).take(256) {
                let toks = tokenize_css_top_level(pair);
                if toks.len() < 2 {
                    return None;
                }
                let x = parse_pos_coord(toks[0], rect.x, rect.w, true)?;
                let y = parse_pos_coord(toks[1], rect.y, rect.h, false)?;
                if !x.is_finite() || !y.is_finite() {
                    return None;
                }
                pts.push((x, y));
            }
            if pts.len() < 3 {
                return None;
            }
            let mut cmds = Vec::with_capacity(pts.len() + 1);
            cmds.push(PathCommand::MoveTo {
                x: pts[0].0,
                y: pts[0].1,
            });
            for &(x, y) in &pts[1..] {
                cmds.push(PathCommand::LineTo { x, y });
            }
            cmds.push(PathCommand::Close);
            Some((cmds, even_odd))
        }
        _ => None,
    }
}

/// Parsed single layer of CSS `text-shadow`.
struct ParsedTextShadow {
    offset_x: f32,
    offset_y: f32,
    blur: f32,
    color: PaintColor,
}

fn parse_text_shadows(raw: &str, fs: f32, default_color: &PaintColor) -> Vec<ParsedTextShadow> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut shadows = Vec::new();
    for layer in split_top_level_commas(trimmed).into_iter().take(8) {
        let mut lengths: Vec<f32> = Vec::new();
        let mut color: Option<PaintColor> = None;
        for tok in tokenize_css_top_level(layer) {
            if let Some(pt) = parse_length_percentage(tok)
                .and_then(|l| l.to_pt(fs, 12.0, None))
                .filter(|v| v.is_finite())
            {
                lengths.push(pt);
            } else if color.is_none()
                && let Some(c) = parse_css_paint_color(tok)
            {
                color = Some(c);
            }
        }
        if lengths.len() >= 2 {
            shadows.push(ParsedTextShadow {
                offset_x: lengths[0].clamp(-72.0, 72.0),
                offset_y: lengths[1].clamp(-72.0, 72.0),
                blur: lengths.get(2).copied().unwrap_or(0.0).clamp(0.0, 48.0),
                color: color.unwrap_or_else(|| default_color.clone()),
            });
        }
    }
    shadows
}

/// Maximum decoded byte size accepted for an inline `data:` URI image (16 MiB).
pub(crate) const MAX_DATA_URI_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_DATA_URI_BASE64_LEN: usize = (MAX_DATA_URI_IMAGE_BYTES / 3 + 2) * 4;

/// Decoded payload from an inline `data:` image URI.
pub(crate) enum DecodedImageData {
    Svg(Vec<u8>),
    Raster(Vec<u8>, ImageFormat),
}

fn decode_bounded_base64(raw: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let trimmed = raw.trim();
    if trimmed.len() > MAX_DATA_URI_BASE64_LEN {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()?;
    (bytes.len() <= MAX_DATA_URI_IMAGE_BYTES).then_some(bytes)
}

/// Decode a bounded `data:` image URI (SVG base64/percent-encoded, PNG, JPEG, or WebP).
pub(crate) fn decode_image_data_uri(uri: &str) -> Option<DecodedImageData> {
    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("data:image/svg+xml") {
        if let Some(b64) = rest
            .strip_prefix(";base64,")
            .or_else(|| rest.strip_prefix(";charset=utf-8;base64,"))
        {
            return decode_bounded_base64(b64).map(DecodedImageData::Svg);
        }
        let (_, body) = rest.split_once(',')?;
        if body.len() > MAX_DATA_URI_IMAGE_BYTES * 3 {
            return None;
        }
        let mut bytes = Vec::with_capacity(body.len().min(MAX_DATA_URI_IMAGE_BYTES));
        let raw = body.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            if bytes.len() >= MAX_DATA_URI_IMAGE_BYTES {
                return None;
            }
            if raw[i] == b'%'
                && i + 2 < raw.len()
                && let Ok(hex) = std::str::from_utf8(&raw[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                bytes.push(val);
                i += 3;
                continue;
            }
            bytes.push(raw[i]);
            i += 1;
        }
        return Some(DecodedImageData::Svg(bytes));
    }
    let (format, b64) = if let Some(rest) = trimmed.strip_prefix("data:image/png;base64,") {
        (ImageFormat::Png, rest)
    } else if let Some(rest) = trimmed
        .strip_prefix("data:image/jpeg;base64,")
        .or_else(|| trimmed.strip_prefix("data:image/jpg;base64,"))
    {
        (ImageFormat::Jpeg, rest)
    } else {
        let rest = trimmed.strip_prefix("data:image/webp;base64,")?;
        (ImageFormat::Webp, rest)
    };
    let data = decode_bounded_base64(b64)?;
    Some(DecodedImageData::Raster(data, format))
}

/// Resolve a CSS `line-height` string into a multiplier relative to `font_size_pt`.
pub(super) fn resolve_line_height_mult(
    raw: Option<&str>,
    font_size_pt: f32,
    default_mult: f32,
) -> f32 {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_mult;
    };
    if val.eq_ignore_ascii_case("normal") {
        return default_mult;
    }
    let fs = font_size_pt.max(1.0);
    if let Ok(unitless) = val.parse::<f32>()
        && unitless.is_finite()
        && unitless > 0.0
    {
        return unitless.clamp(0.95, 3.5);
    }
    if let Some(lp) = parse_length_percentage(val)
        && let Some(pt) = lp.to_pt(fs, 12.0, Some(fs))
        && pt.is_finite()
        && pt > 0.0
    {
        return (pt / fs).clamp(0.95, 3.5);
    }
    default_mult
}

/// Convert a laid-out [`MathBox`] into [`TaggedDrawItem`] primitives at `(origin_x, baseline_y)`.
///
/// Text runs keep `tag` so accessibility and footnote text extraction stay accurate;
/// geometric rules, rectangles, and vector paths are tagged as [`SemanticTag::Artifact`].
pub(super) fn emit_math_box(
    items: &mut Vec<TaggedDrawItem>,
    math: &MathBox,
    origin_x: f32,
    baseline_y: f32,
    tag: &SemanticTag,
    href: Option<&str>,
) {
    let formula_tag = if matches!(
        tag,
        SemanticTag::Artifact
            | SemanticTag::Formula { .. }
            | SemanticTag::Footnote
            | SemanticTag::StructuredTableCell(_)
    ) {
        tag.clone()
    } else {
        let mut alt = String::new();
        for prim in &math.primitives {
            if let MathPrimitive::TextRun { text, .. } = prim {
                let t = text.trim();
                if !t.is_empty() {
                    if !alt.is_empty() {
                        alt.push(' ');
                    }
                    alt.push_str(t);
                }
            }
        }
        if alt.is_empty() {
            alt.push_str("Formula");
        }
        SemanticTag::Formula { alt }
    };
    for prim in &math.primitives {
        match prim {
            MathPrimitive::TextRun {
                x,
                baseline_y: by,
                font_id,
                font_size_pt,
                color,
                text,
                glyphs,
                advance_pt,
            } => {
                items.push(TaggedDrawItem {
                    tag: formula_tag.clone(),
                    item: DrawItem::TextRun {
                        x: origin_x + x,
                        baseline_y: baseline_y + by,
                        font_id: *font_id,
                        font_size_pt: *font_size_pt,
                        color: color.clone(),
                        text: text.clone(),
                        glyphs: glyphs.clone(),
                        advance_pt: *advance_pt,
                        rotation_deg: 0.0,
                        href: href.map(str::to_owned),
                        font_variations: Vec::new(),
                        lang: None,
                    },
                });
            }
            MathPrimitive::Line {
                x1,
                y1,
                x2,
                y2,
                color,
                width_pt,
            } => {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1: origin_x + x1,
                        y1: baseline_y + y1,
                        x2: origin_x + x2,
                        y2: baseline_y + y2,
                        color: color.clone(),
                        width_pt: *width_pt,
                    },
                });
            }
            MathPrimitive::Rect {
                x,
                y,
                w,
                h,
                fill,
                stroke,
            } => {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: RectPt {
                            x: origin_x + x,
                            y: baseline_y + y,
                            w: *w,
                            h: *h,
                        },
                        fill: fill.clone(),
                        stroke: stroke.clone(),
                    },
                });
            }
            MathPrimitive::Path {
                commands,
                fill,
                stroke,
            } => {
                let mapped = commands
                    .iter()
                    .map(|cmd| match *cmd {
                        MathPathCmd::MoveTo { x, y } => PathCommand::MoveTo {
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::LineTo { x, y } => PathCommand::LineTo {
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::CubicTo {
                            cx1,
                            cy1,
                            cx2,
                            cy2,
                            x,
                            y,
                        } => PathCommand::CubicTo {
                            cx1: origin_x + cx1,
                            cy1: baseline_y + cy1,
                            cx2: origin_x + cx2,
                            cy2: baseline_y + cy2,
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::Close => PathCommand::Close,
                    })
                    .collect();
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Path {
                        commands: mapped,
                        fill: fill.clone(),
                        stroke: stroke.clone(),
                    },
                });
            }
        }
    }
}

/// Emit a positioned run with optional inline background/border chip and underline/line-through lines.
pub(super) fn push_decorated_run(
    items: &mut Vec<TaggedDrawItem>,
    run: &crate::inline::PositionedRun,
    x_origin: f32,
    baseline_y: f32,
    tag: &SemanticTag,
) {
    let needs_prepress =
        run.overprint != crate::style::OverprintMode::Auto || run.processing_step.is_some();
    if needs_prepress {
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::PrepressPush {
                overprint: run.overprint,
                processing_step: run.processing_step.clone(),
            },
        });
    }
    push_decorated_run_inner(items, run, x_origin, baseline_y, tag);
    if needs_prepress {
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::PrepressPop,
        });
    }
}

fn push_decorated_run_inner(
    items: &mut Vec<TaggedDrawItem>,
    run: &crate::inline::PositionedRun,
    x_origin: f32,
    baseline_y: f32,
    tag: &SemanticTag,
) {
    let x = x_origin + run.inline_offset_pt;
    let by = baseline_y + run.baseline_shift_pt;
    if let Some(ref ruby) = run.inline_ruby {
        let fs = run.font_size_pt;
        let paint = run.effective_paint();
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && ruby.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - ruby.ascent_pt - 0.5,
                        w: ruby.width_pt + 2.4,
                        h: ruby.ascent_pt + ruby.descent_pt + 1.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        for br in &ruby.base_runs {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + br.x_pt,
                    baseline_y: by + br.y_offset_pt,
                    font_id: br.font_id,
                    font_size_pt: br.font_size_pt,
                    color: br.color.clone(),
                    text: br.text.clone(),
                    glyphs: br.glyphs.clone(),
                    advance_pt: br.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: run.font_variations.clone(),
                    lang: run.lang.clone(),
                },
            });
        }
        for rr in &ruby.ruby_runs {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + rr.x_pt,
                    baseline_y: by + rr.y_offset_pt,
                    font_id: rr.font_id,
                    font_size_pt: rr.font_size_pt,
                    color: rr.color.clone(),
                    text: rr.text.clone(),
                    glyphs: rr.glyphs.clone(),
                    advance_pt: rr.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: Vec::new(),
                    lang: run.lang.clone(),
                },
            });
        }
        if let Some(ref emph) = run.emphasis_mark {
            let emph_paint = emph.color.as_ref().unwrap_or(&paint);
            for br in &ruby.base_runs {
                let mut gx = x + br.x_pt;
                let mut idx = 0usize;
                while idx < br.glyphs.len() {
                    let cluster = br.glyphs[idx].cluster;
                    let mut cluster_adv = 0.0_f32;
                    while idx < br.glyphs.len() && br.glyphs[idx].cluster == cluster {
                        cluster_adv += br.glyphs[idx].x_advance_pt;
                        idx += 1;
                    }
                    let ch = br
                        .text
                        .get(cluster as usize..)
                        .and_then(|s| s.chars().next());
                    if let Some(c) = ch
                        && !crate::ja::is_jlreq_emphasis_exempt(c)
                        && cluster_adv > 0.0
                    {
                        let mark_x = gx + (cluster_adv - emph.advance_pt) * 0.5;
                        items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::TextRun {
                                x: mark_x,
                                baseline_y: by + emph.y_offset_pt,
                                font_id: emph.font_id,
                                font_size_pt: emph.font_size_pt,
                                color: emph_paint.clone(),
                                text: emph.text.clone(),
                                glyphs: emph.glyphs.clone(),
                                advance_pt: emph.advance_pt,
                                rotation_deg: 0.0,
                                href: None,
                                font_variations: Vec::new(),
                                lang: None,
                            },
                        });
                    }
                    gx += cluster_adv;
                }
            }
        }
        if ruby.width_pt > 0.0 {
            let stroke_w = run
                .decoration_thickness_pt
                .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
            let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
            if run.underline {
                let default_off = if run.underline_position.horizontal_is_under() {
                    (fs * 0.28).max(2.2)
                } else {
                    (fs * 0.14).max(1.2)
                };
                let y = by + run.underline_offset_pt.unwrap_or(default_off);
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + ruby.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
            if run.line_through {
                let y = by - fs * 0.30;
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + ruby.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
        }
        return;
    }
    if let Some(ref warichu) = run.inline_warichu {
        let fs = run.font_size_pt;
        let paint = run.effective_paint();
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && warichu.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - warichu.ascent_pt - 0.5,
                        w: warichu.width_pt + 2.4,
                        h: warichu.ascent_pt + warichu.descent_pt + 1.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        for wr in warichu.top_runs.iter().chain(warichu.bottom_runs.iter()) {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + wr.x_pt,
                    baseline_y: by + wr.y_offset_pt,
                    font_id: wr.font_id,
                    font_size_pt: wr.font_size_pt,
                    color: wr.color.clone(),
                    text: wr.text.clone(),
                    glyphs: wr.glyphs.clone(),
                    advance_pt: wr.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: run.font_variations.clone(),
                    lang: run.lang.clone(),
                },
            });
        }
        if warichu.width_pt > 0.0 {
            let stroke_w = run
                .decoration_thickness_pt
                .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
            let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
            if run.underline {
                let default_off = if run.underline_position.horizontal_is_under() {
                    (fs * 0.28).max(2.2)
                } else {
                    (fs * 0.14).max(1.2)
                };
                let y = by + run.underline_offset_pt.unwrap_or(default_off);
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + warichu.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
            if run.line_through {
                let y = by - fs * 0.30;
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + warichu.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
        }
        return;
    }
    if let Some(ref math) = run.inline_math {
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && math.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - math.ascent_pt - 1.0,
                        w: math.width_pt + 2.4,
                        h: math.ascent_pt + math.descent_pt + 2.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        emit_math_box(items, math, x, by, tag, run.href.as_deref());
        return;
    }
    let fs = run.font_size_pt;
    let paint = run.effective_paint();

    if (run.inline_bg.is_some() || run.inline_border.is_some()) && run.advance_pt > 0.0 {
        let radius = if run.inline_border.is_some() {
            2.0
        } else {
            0.0
        };
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: make_rect_item(
                RectPt {
                    x: x - 1.2,
                    y: by - fs * 0.88,
                    w: run.advance_pt + 2.4,
                    h: fs * 1.18,
                },
                radius,
                run.inline_bg.clone(),
                run.inline_border.clone().map(|c| (c, 0.5)),
            ),
        });
    }

    if paint.alpha() == 0 {
        return;
    }

    if let Some(ref raw_shadow) = run.text_shadow {
        let shadows = parse_text_shadows(raw_shadow, fs, &paint);
        for sh in shadows.iter().rev() {
            if sh.color.alpha() == 0 {
                continue;
            }
            if sh.blur <= 0.25 {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TextRun {
                        x: x + sh.offset_x,
                        baseline_y: by + sh.offset_y,
                        font_id: run.font_id,
                        font_size_pt: fs,
                        color: sh.color.clone(),
                        text: run.text.clone(),
                        glyphs: run.glyphs.clone(),
                        advance_pt: run.advance_pt,
                        rotation_deg: 0.0,
                        href: None,
                        font_variations: run.font_variations.clone(),
                        lang: None,
                    },
                });
            } else {
                let r = (sh.blur * 0.45).clamp(0.35, 12.0);
                let offsets = [
                    (-r, -r, 0.30_f32),
                    (r, -r, 0.30),
                    (-r, r, 0.30),
                    (r, r, 0.30),
                    (0.0, 0.0, 0.45),
                ];
                for (ox, oy, alpha_scale) in offsets {
                    let col = with_scaled_alpha(&sh.color, alpha_scale);
                    if col.alpha() == 0 {
                        continue;
                    }
                    items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::TextRun {
                            x: x + sh.offset_x + ox,
                            baseline_y: by + sh.offset_y + oy,
                            font_id: run.font_id,
                            font_size_pt: fs,
                            color: col,
                            text: run.text.clone(),
                            glyphs: run.glyphs.clone(),
                            advance_pt: run.advance_pt,
                            rotation_deg: 0.0,
                            href: None,
                            font_variations: run.font_variations.clone(),
                            lang: None,
                        },
                    });
                }
            }
        }
    }

    items.push(TaggedDrawItem {
        tag: tag.clone(),
        item: DrawItem::TextRun {
            x,
            baseline_y: by,
            font_id: run.font_id,
            font_size_pt: fs,
            color: paint.clone(),
            text: run.text.clone(),
            glyphs: run.glyphs.clone(),
            advance_pt: run.advance_pt,
            rotation_deg: 0.0,
            href: run.href.clone(),
            font_variations: run.font_variations.clone(),
            lang: run.lang.clone(),
        },
    });

    // JLREQ §3.3.9 / §3.5: emit horizontal emphasis marks (圏点・傍点) centered over/under
    // each non-exempt character cluster (skipping whitespace, control chars, and punctuation).
    if let Some(ref emph) = run.emphasis_mark {
        let emph_paint = emph.color.as_ref().unwrap_or(&paint);
        let mut gx = x;
        let mut idx = 0usize;
        while idx < run.glyphs.len() {
            let cluster = run.glyphs[idx].cluster;
            let mut cluster_adv = 0.0_f32;
            while idx < run.glyphs.len() && run.glyphs[idx].cluster == cluster {
                cluster_adv += run.glyphs[idx].x_advance_pt;
                idx += 1;
            }
            let ch = run
                .text
                .get(cluster as usize..)
                .and_then(|s| s.chars().next());
            if let Some(c) = ch
                && !crate::ja::is_jlreq_emphasis_exempt(c)
                && cluster_adv > 0.0
            {
                let mark_x = gx + (cluster_adv - emph.advance_pt) * 0.5;
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TextRun {
                        x: mark_x,
                        baseline_y: by + emph.y_offset_pt,
                        font_id: emph.font_id,
                        font_size_pt: emph.font_size_pt,
                        color: emph_paint.clone(),
                        text: emph.text.clone(),
                        glyphs: emph.glyphs.clone(),
                        advance_pt: emph.advance_pt,
                        rotation_deg: 0.0,
                        href: None,
                        font_variations: Vec::new(),
                        lang: None,
                    },
                });
            }
            gx += cluster_adv;
        }
    }

    if run.advance_pt > 0.0 {
        let stroke_w = run
            .decoration_thickness_pt
            .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
        let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
        if run.underline {
            let default_off = if run.underline_position.horizontal_is_under() {
                (fs * 0.28).max(2.2)
            } else {
                (fs * 0.14).max(1.2)
            };
            let y = by + run.underline_offset_pt.unwrap_or(default_off);
            push_text_decoration_stroke(
                items,
                x,
                y,
                x + run.advance_pt,
                y,
                dec_color,
                stroke_w,
                run.decoration_style,
            );
        }
        if run.line_through {
            let y = by - fs * 0.30;
            push_text_decoration_stroke(
                items,
                x,
                y,
                x + run.advance_pt,
                y,
                dec_color,
                stroke_w,
                run.decoration_style,
            );
        }
    }
}

/// Extract intrinsic pixel `(width, height)` from PNG, JPEG, or WebP headers without extra crates.
pub(super) fn detect_raster_dimensions(data: &[u8], format: ImageFormat) -> Option<(u32, u32)> {
    match format {
        ImageFormat::Png => {
            const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
            if data.len() < 24 || &data[0..8] != SIG {
                return None;
            }
            let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
            let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
            (w > 0 && h > 0).then_some((w, h))
        }
        ImageFormat::Jpeg => {
            if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
                return None;
            }
            let mut pos = 2usize;
            while pos + 4 < data.len() {
                if data[pos] != 0xFF {
                    pos += 1;
                    continue;
                }
                while pos < data.len() && data[pos] == 0xFF {
                    pos += 1;
                }
                if pos >= data.len() {
                    break;
                }
                let marker = data[pos];
                pos += 1;
                if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
                    continue;
                }
                if pos + 2 > data.len() {
                    break;
                }
                let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
                if seg_len < 2 || pos + seg_len > data.len() {
                    break;
                }
                if matches!(marker, 0xC0..=0xC2) && pos + 7 <= data.len() {
                    let h = u16::from_be_bytes([data[pos + 3], data[pos + 4]]) as u32;
                    let w = u16::from_be_bytes([data[pos + 5], data[pos + 6]]) as u32;
                    return (w > 0 && h > 0).then_some((w, h));
                }
                pos += seg_len;
            }
            None
        }
        ImageFormat::Webp => {
            if data.len() < 30 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
                return None;
            }
            match &data[12..16] {
                b"VP8X" if data.len() >= 30 => {
                    let w = 1 + u32::from_le_bytes([data[24], data[25], data[26], 0]);
                    let h = 1 + u32::from_le_bytes([data[27], data[28], data[29], 0]);
                    (w > 0 && h > 0).then_some((w, h))
                }
                b"VP8L" if data.len() >= 25 && data[20] == 0x2F => {
                    let b0 = u32::from(data[21]);
                    let b1 = u32::from(data[22]);
                    let b2 = u32::from(data[23]);
                    let b3 = u32::from(data[24]);
                    let w = 1 + (((b1 & 0x3F) << 8) | b0);
                    let h = 1 + (((b3 & 0x0F) << 10) | (b2 << 2) | ((b1 & 0xC0) >> 6));
                    (w > 0 && h > 0).then_some((w, h))
                }
                b"VP8 " if data.len() >= 30 => {
                    let w = (u16::from_le_bytes([data[26], data[27]]) & 0x3FFF) as u32;
                    let h = (u16::from_le_bytes([data[28], data[29]]) & 0x3FFF) as u32;
                    (w > 0 && h > 0).then_some((w, h))
                }
                _ => None,
            }
        }
    }
}

/// Shared SVG font database handle (`()` when built without the `svg` feature).
#[cfg(feature = "svg")]
pub(super) type SvgFontDb = std::sync::Arc<usvg::fontdb::Database>;

/// Shared SVG font database handle (`()` when built without the `svg` feature).
#[cfg(not(feature = "svg"))]
pub(super) type SvgFontDb = ();

/// Measure intrinsic `(width, height)` of an SVG document in `pt`.
#[cfg(feature = "svg")]
pub(super) fn measure_svg_intrinsic_size(
    bytes: &[u8],
    fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    let normalized = crate::svg_compat::preprocess_svg_foreign_objects(bytes);
    let opts = crate::font::hardened_usvg_options(fontdb.clone());
    usvg::Tree::from_data(&normalized, &opts)
        .map(|t| (t.size().width().max(1.0), t.size().height().max(1.0)))
        .unwrap_or(fallback)
}

/// Measure intrinsic `(width, height)` of an SVG document in `pt` (no-`svg` fallback).
#[cfg(not(feature = "svg"))]
pub(super) fn measure_svg_intrinsic_size(
    _bytes: &[u8],
    _fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    fallback
}
