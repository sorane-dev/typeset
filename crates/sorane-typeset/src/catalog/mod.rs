// SPDX-License-Identifier: MIT OR Apache-2.0

//! High-throughput, deterministic glyph catalog & variant-group specimen typesetting engine.
//!
//! Renders structured JSON character catalogs (e.g., 70,000+ CJK repertoire entries with
//! MJ/GJ figure codes, UCS/IVS code points, and variant/shrinkage groups) directly to a
//! [`FragmentTree`] without routing tens of thousands of DOM nodes through CSS cascade or
//! `taffy` layout.

mod cover;
mod sections;
mod text;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    TypesetError,
    css::values::PageSize,
    font::FontBundle,
    inline::ColorRgba,
    layout::{AnchorTarget, ConvergenceInfo, FragmentTree},
    pdf::{PdfMetadata, PdfOptions, render_pdf_with_metadata},
    style::PhysicalEdges,
};

const MM_TO_PT: f32 = 72.0 / 25.4;

// Editorial palette matching moji-book's A5 design system (藍鉄 / 藍白 / 生成り / 茶金).
const COLOR_INK: ColorRgba = ColorRgba::rgb(0x1e, 0x29, 0x3b);
const COLOR_MUTED: ColorRgba = ColorRgba::rgb(0x47, 0x55, 0x69);
const COLOR_FAINT: ColorRgba = ColorRgba::rgb(0x64, 0x74, 0x8b);
const COLOR_ACCENT: ColorRgba = ColorRgba::rgb(0x1c, 0x35, 0x5e);
const COLOR_GOLD: ColorRgba = ColorRgba::rgb(0x8a, 0x6d, 0x3b);
const COLOR_GOLD_BG: ColorRgba = ColorRgba::rgb(0xf9, 0xf6, 0xee);
const COLOR_ACCENT_BG: ColorRgba = ColorRgba::rgb(0xf4, 0xf7, 0xfb);
const COLOR_BORDER: ColorRgba = ColorRgba::rgb(0xcb, 0xd5, 0xe1);
const COLOR_GUIDE: ColorRgba = ColorRgba::rgb(0xe8, 0xee, 0xf5);
const COLOR_WHITE: ColorRgba = ColorRgba::WHITE;
const COLOR_TAG_IVS_BG: ColorRgba = ColorRgba::rgb(0xee, 0xe7, 0xd5);
const COLOR_TAG_GJ_BG: ColorRgba = ColorRgba::rgb(0xdf, 0xe8, 0xf4);
const COLOR_TAG_COMPAT_BG: ColorRgba = ColorRgba::rgb(0xf3, 0xe2, 0xe2);
const COLOR_TAG_COMPAT_TEXT: ColorRgba = ColorRgba::rgb(0x88, 0x28, 0x28);

/// Visual tone distinguishing character repertoire classes on catalog cards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CatalogTone {
    /// Standard base character (white cell background).
    #[default]
    Default,
    /// Variation-selector sequence / alternate glyph (warm ivory tint).
    Ivs,
    /// Additional/provisional repertoire character such as GJ (cool pale indigo tint).
    Gj,
    /// Compatibility ideograph or special warning character (soft rose badge).
    Compat,
}

impl CatalogTone {
    fn card_bg(self) -> ColorRgba {
        match self {
            Self::Default => COLOR_WHITE,
            Self::Ivs => COLOR_GOLD_BG,
            Self::Gj => COLOR_ACCENT_BG,
            Self::Compat => ColorRgba::rgb(0xfd, 0xf6, 0xf6),
        }
    }

    fn header_band_bg(self) -> ColorRgba {
        match self {
            Self::Default => ColorRgba::rgb(0xf8, 0xfa, 0xfc),
            Self::Ivs => COLOR_TAG_IVS_BG,
            Self::Gj => COLOR_TAG_GJ_BG,
            Self::Compat => COLOR_TAG_COMPAT_BG,
        }
    }

    fn badge_color(self) -> ColorRgba {
        match self {
            Self::Default => COLOR_ACCENT,
            Self::Ivs => COLOR_GOLD,
            Self::Gj => COLOR_ACCENT,
            Self::Compat => COLOR_TAG_COMPAT_TEXT,
        }
    }
}

/// Page geometry defaults for a [`CatalogDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogPageConfig {
    /// Paper size name (`"A4"`, `"B5"`, or `"A5"`). Defaults to `"A4"`.
    #[serde(default = "default_page_size")]
    pub size: String,
    /// Margins `[top, right, bottom, left]` in millimeters.
    #[serde(default = "default_margin_mm")]
    pub margin_mm: [f32; 4],
    /// Default grid columns for `kind: "grid"` sections.
    #[serde(default = "default_columns")]
    pub columns: usize,
    /// Default grid rows per page for `kind: "grid"` sections.
    #[serde(default = "default_rows")]
    pub rows: usize,
}

fn default_page_size() -> String {
    "A4".to_owned()
}
fn default_margin_mm() -> [f32; 4] {
    [15.0, 15.0, 14.0, 12.0]
}
fn default_columns() -> usize {
    9
}
fn default_rows() -> usize {
    10
}

impl Default for CatalogPageConfig {
    fn default() -> Self {
        Self {
            size: default_page_size(),
            margin_mm: default_margin_mm(),
            columns: default_columns(),
            rows: default_rows(),
        }
    }
}

impl CatalogPageConfig {
    fn resolve_page_size(&self) -> PageSize {
        match self.size.trim().to_ascii_uppercase().as_str() {
            "A5" => PageSize {
                width_pt: 148.0 * MM_TO_PT,
                height_pt: 210.0 * MM_TO_PT,
            },
            "B5" => PageSize {
                width_pt: 182.0 * MM_TO_PT,
                height_pt: 257.0 * MM_TO_PT,
            },
            _ => PageSize::A4,
        }
    }

    fn margins_pt(&self) -> PhysicalEdges<f32> {
        PhysicalEdges {
            top: self.margin_mm[0].max(6.0) * MM_TO_PT,
            right: self.margin_mm[1].max(6.0) * MM_TO_PT,
            bottom: self.margin_mm[2].max(6.0) * MM_TO_PT,
            left: self.margin_mm[3].max(6.0) * MM_TO_PT,
        }
    }
}

/// Font family and sizing configuration for a [`CatalogDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogTypography {
    /// Family name used for large specimen glyphs (e.g. `"文選明朝"`).
    #[serde(default = "default_glyph_family")]
    pub glyph_family: String,
    /// Family name used for section headings, IDs, and Japanese labels.
    #[serde(default = "default_ui_family")]
    pub ui_family: String,
    /// Family name used for hexadecimal code points.
    #[serde(default = "default_mono_family")]
    pub mono_family: String,
    /// Primary specimen glyph size in points (`pt`) for stamp cards.
    #[serde(default = "default_glyph_size_pt")]
    pub glyph_size_pt: f32,
    /// Optional Variable Font `wght` coordinate applied to specimen glyphs.
    #[serde(default = "default_glyph_weight")]
    pub glyph_weight: Option<f32>,
}

fn default_glyph_family() -> String {
    "文選明朝".to_owned()
}
fn default_ui_family() -> String {
    "UI Sans".to_owned()
}
fn default_mono_family() -> String {
    "Mono".to_owned()
}
fn default_glyph_size_pt() -> f32 {
    22.0
}
fn default_glyph_weight() -> Option<f32> {
    Some(450.0)
}

impl Default for CatalogTypography {
    fn default() -> Self {
        Self {
            glyph_family: default_glyph_family(),
            ui_family: default_ui_family(),
            mono_family: default_mono_family(),
            glyph_size_pt: default_glyph_size_pt(),
            glyph_weight: default_glyph_weight(),
        }
    }
}

/// Single character card entry in a [`CatalogSection::Grid`] section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// Figure identifier (e.g. `"MJ029194"`, `"GJ000001"`).
    pub id: String,
    /// Character or IVS sequence rendered as the large central specimen glyph.
    pub glyph: String,
    /// Formatted code point string (e.g. `"U+9BD6 E0103"` or `"U+100000"`).
    pub codepoint: String,
    /// Optional short top-right badge (e.g. `"J1"`, `"常"`, `"GJ"`, `"互"`).
    #[serde(default)]
    pub badge: String,
    /// Optional secondary metadata line (e.g. `"→ 辺  JIS90"` or `"仮名"`).
    #[serde(default)]
    pub sub_line: String,
    /// Card color tone.
    #[serde(default)]
    pub tone: CatalogTone,
    /// Optional group key used for cross-referencing or running-header hints.
    #[serde(default)]
    pub group_key: Option<String>,
    /// Optional second-level PDF bookmark label anchored at this card.
    #[serde(default)]
    pub outline_marker: Option<String>,
}

/// Single variant glyph chip within a [`VariantGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantMember {
    /// Figure identifier (e.g. `"MJ029194"`).
    pub id: String,
    /// Character or IVS sequence rendered in the chip.
    pub glyph: String,
    /// Compact code point label (e.g. `"U+9BD6 E0103"`).
    pub codepoint: String,
    /// Short classification tag (e.g. `"既定"`, `"IVS"`, `"JIS90"`, `"互換"`, `"GJ"`).
    #[serde(default)]
    pub tag: String,
    /// Chip color tone.
    #[serde(default)]
    pub tone: CatalogTone,
    /// Optional explicit link target; defaults to `#<id>` when `id` is non-empty.
    #[serde(default)]
    pub href: Option<String>,
}

/// One representative character heading paired with its variant/shrinkage members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantGroup {
    /// Representative character displayed in the group header band.
    pub head_glyph: String,
    /// Representative code point (e.g. `"U+8FBA"`).
    pub head_codepoint: String,
    /// Short label after the code point (e.g. `"J1・常用"`).
    #[serde(default)]
    pub head_label: String,
    /// Optional explanatory note aligned right in the header band.
    #[serde(default)]
    pub note: String,
    /// Ordered variant/shrinkage members belonging to this group.
    pub members: Vec<VariantMember>,
    /// Optional second-level PDF bookmark label anchored at this group header.
    #[serde(default)]
    pub outline_marker: Option<String>,
}

/// Logical section inside a [`CatalogDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CatalogSection {
    /// Uniform vertical stamp-card repertoire grid.
    Grid {
        /// Section title used in running headers and PDF bookmarks.
        title: String,
        /// Optional subtitle shown beneath the title on the cover/summary.
        #[serde(default)]
        subtitle: String,
        /// Short outer-edge thumb-index label (e.g. `"MJ"`, `"GJ"`).
        #[serde(default)]
        thumb_label: String,
        /// Optional column count override.
        #[serde(default)]
        columns: Option<usize>,
        /// Optional row count override.
        #[serde(default)]
        rows: Option<usize>,
        /// Ordered character entries.
        entries: Vec<CatalogEntry>,
    },
    /// Grouped variant/shrinkage comparison sheets.
    VariantGroups {
        /// Section title used in running headers and PDF bookmarks.
        title: String,
        /// Optional subtitle shown on the cover/summary.
        #[serde(default)]
        subtitle: String,
        /// Short outer-edge thumb-index label (e.g. `"異体"`).
        #[serde(default)]
        thumb_label: String,
        /// Chips per row (defaults to `8`).
        #[serde(default)]
        chips_per_row: Option<usize>,
        /// Pack compact groups (2–3 members in 3 columns, 4–5 members in 2 columns) to reduce page count.
        #[serde(default)]
        compact_columns: bool,
        /// Ordered variant groups.
        groups: Vec<VariantGroup>,
    },
}

/// Top-level JSON document accepted by `--from catalog` and [`parse_catalog_json`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogDocument {
    /// Main title shown on the specimen cover page.
    pub title: String,
    /// Optional subtitle shown under the main title.
    #[serde(default)]
    pub subtitle: String,
    /// Edition / version line (e.g. `"Prototype v0.1"`).
    #[serde(default)]
    pub edition: String,
    /// Optional rights / attribution notice rendered on the cover page.
    #[serde(default)]
    pub license_note: String,
    /// Page geometry configuration.
    #[serde(default)]
    pub page: CatalogPageConfig,
    /// Typography configuration.
    #[serde(default)]
    pub typography: CatalogTypography,
    /// Ordered catalog sections.
    pub sections: Vec<CatalogSection>,
}

/// Parse a structured catalog JSON document.
pub fn parse_catalog_json(raw: &str) -> Result<CatalogDocument, TypesetError> {
    serde_json::from_str(raw)
        .map_err(|e| TypesetError::WebPub(format!("invalid catalog JSON: {e}")))
}

/// Render a [`CatalogDocument`] directly to deterministic PDF bytes.
pub fn render_catalog_to_pdf(
    doc: &CatalogDocument,
    fonts: &FontBundle,
    options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<Vec<u8>, TypesetError> {
    let tree = paginate_catalog(doc, fonts)?;
    render_pdf_with_metadata(&tree, fonts, options, metadata)
}

/// Paginate a [`CatalogDocument`] directly into a deterministic [`FragmentTree`].
pub fn paginate_catalog(
    doc: &CatalogDocument,
    fonts: &FontBundle,
) -> Result<FragmentTree, TypesetError> {
    if fonts.is_empty() {
        return Err(TypesetError::NoFontsLoaded);
    }
    let matcher = text::CatalogFontMatcher::new(fonts, &doc.typography);
    let mut session = fonts.shaping_session();
    let page_size = doc.page.resolve_page_size();
    let margins = doc.page.margins_pt();
    let body_top = margins.top + 8.0;
    let body_left = margins.left;
    let body_w = (page_size.width_pt - margins.left - margins.right).max(100.0);
    let body_h = (page_size.height_pt - body_top - margins.bottom - 10.0).max(100.0);
    let geom = sections::CatalogPageGeometry {
        page_size,
        margins,
        body_top,
        body_left,
        body_w,
        body_h,
        total_sections: doc.sections.len(),
    };

    let mut pages = Vec::new();
    let mut outlines = Vec::new();
    let mut anchors: BTreeMap<String, AnchorTarget> = BTreeMap::new();

    pages.push(cover::build_cover_page(
        doc,
        &matcher,
        &mut session,
        page_size,
        margins,
    ));

    for (sec_idx, section) in doc.sections.iter().enumerate() {
        let section_start_page = pages.len();
        anchors
            .entry(format!("sec-{sec_idx}"))
            .or_insert(AnchorTarget {
                page_index: section_start_page,
                display_page_number: section_start_page + 1,
                y_pt: margins.top,
            });
        match section {
            CatalogSection::Grid {
                title,
                thumb_label,
                columns,
                rows,
                entries,
                ..
            } => sections::paginate_grid_section(
                doc,
                &matcher,
                &mut session,
                &geom,
                sec_idx,
                section_start_page,
                title,
                thumb_label,
                *columns,
                *rows,
                entries,
                &mut pages,
                &mut outlines,
                &mut anchors,
            ),
            CatalogSection::VariantGroups {
                title,
                thumb_label,
                chips_per_row,
                compact_columns,
                groups,
                ..
            } => sections::paginate_variant_groups_section(
                &matcher,
                &mut session,
                &geom,
                sec_idx,
                section_start_page,
                title,
                thumb_label,
                *chips_per_row,
                *compact_columns,
                groups,
                &mut pages,
                &mut outlines,
                &mut anchors,
            ),
        }
    }

    Ok(FragmentTree {
        diagnostics: Vec::new(),
        pages,
        outlines,
        anchors,
        convergence: ConvergenceInfo {
            passes: 1,
            converged: true,
        },
        index_entries: Vec::new(),
        reading_progression: crate::style::WritingMode::HorizontalTb,
    })
}
