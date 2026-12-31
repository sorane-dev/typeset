// SPDX-License-Identifier: MIT OR Apache-2.0

//! High-throughput, deterministic glyph catalog & variant-group specimen typesetting engine.
//!
//! Renders structured JSON character catalogs (e.g., 70,000+ CJK repertoire entries with
//! MJ/GJ figure codes, UCS/IVS code points, and variant/shrinkage groups) directly to a
//! [`FragmentTree`] without routing tens of thousands of DOM nodes through CSS cascade or
//! `taffy` layout.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    TypesetError,
    css::values::PageSize,
    font::{FontBundle, FontId, FontVariation, ShapingSession, normalize_font_family_name},
    inline::{ColorRgba, PaintColor},
    layout::{
        AnchorTarget, ConvergenceInfo, DrawItem, FragmentTree, OutlineEntry, PageFragment,
        PathCommand, RectPt, SemanticTag, TaggedDrawItem,
    },
    pdf::{PdfMetadata, PdfOptions, render_pdf_with_metadata},
    style::{PageMarks, PhysicalEdges},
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

#[inline]
fn is_variation_selector(ch: char) -> bool {
    let cp = ch as u32;
    (0xFE00..=0xFE0F).contains(&cp) || (0xE0100..=0xE01EF).contains(&cp)
}

/// Split text into `(base, optional_vs, byte_start, byte_end)` grapheme clusters sufficient
/// for CJK repertoire catalogs (base char + optional SVS/IVS selector).
fn split_ivs_clusters(text: &str) -> Vec<(char, Option<char>, usize, usize)> {
    let mut out = Vec::new();
    let mut iter = text.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        let mut end = start + ch.len_utf8();
        let mut selector = None;
        if let Some(&(_, next_ch)) = iter.peek()
            && is_variation_selector(next_ch)
        {
            end += next_ch.len_utf8();
            selector = Some(next_ch);
            let _ = iter.next();
        }
        out.push((ch, selector, start, end));
    }
    out
}

struct CatalogFontMatcher<'a> {
    fonts: &'a FontBundle,
    glyph_ids: Vec<FontId>,
    ui_regular_ids: Vec<FontId>,
    ui_bold_ids: Vec<FontId>,
    mono_ids: Vec<FontId>,
    all_ids: Vec<FontId>,
    glyph_variations: Vec<Vec<FontVariation>>,
    ui_bold_variations: Vec<Vec<FontVariation>>,
}

impl<'a> CatalogFontMatcher<'a> {
    fn new(fonts: &'a FontBundle, typo: &CatalogTypography) -> Self {
        let faces = fonts.faces();
        let glyph_norm = normalize_font_family_name(&typo.glyph_family);
        let ui_norm = normalize_font_family_name(&typo.ui_family);
        let mono_norm = normalize_font_family_name(&typo.mono_family);

        let matches_family = |idx: usize, target: &str| {
            let f = &faces[idx];
            f.family.as_deref() == Some(target)
                || f.aliases.iter().any(|a| a == target)
                || f.open_type_families.iter().any(|a| a == target)
        };

        let all_ids: Vec<FontId> = (0..faces.len()).map(FontId).collect();
        let glyph_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &glyph_norm))
            .map(FontId)
            .collect();
        let ui_regular_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &ui_norm) && !faces[i].italic && faces[i].weight <= 500)
            .map(FontId)
            .collect();
        let ui_bold_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &ui_norm) && !faces[i].italic && faces[i].weight >= 600)
            .map(FontId)
            .collect();
        let mono_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &mono_norm) && !faces[i].italic)
            .map(FontId)
            .collect();

        let glyph_variations = (0..faces.len())
            .map(|i| {
                let id = FontId(i);
                if let Some(w) = typo.glyph_weight {
                    let wt = w.round().clamp(100.0, 900.0) as u16;
                    fonts.resolve_variations(id, typo.glyph_size_pt, wt, false, &[])
                } else {
                    Vec::new()
                }
            })
            .collect();

        let ui_bold_variations = (0..faces.len())
            .map(|i| fonts.resolve_variations(FontId(i), 7.0, 700, false, &[]))
            .collect();

        Self {
            fonts,
            glyph_ids,
            ui_regular_ids,
            ui_bold_ids,
            mono_ids,
            all_ids,
            glyph_variations,
            ui_bold_variations,
        }
    }

    fn pick_from(
        &self,
        candidates: &[FontId],
        base: char,
        selector: Option<char>,
    ) -> Option<FontId> {
        if let Some(vs) = selector
            && let Some(&id) = candidates
                .iter()
                .find(|&&id| self.fonts.face_covers_ivs(id.0, base, vs))
        {
            return Some(id);
        }
        candidates
            .iter()
            .find(|&&id| self.fonts.covers_char(id, base))
            .copied()
    }

    fn select_glyph(&self, base: char, selector: Option<char>) -> FontId {
        self.pick_from(&self.glyph_ids, base, selector)
            .or_else(|| self.pick_from(&self.all_ids, base, selector))
            .unwrap_or(FontId(0))
    }

    fn select_ui(&self, base: char, selector: Option<char>, bold: bool) -> FontId {
        if bold {
            self.pick_from(&self.ui_bold_ids, base, selector)
                .or_else(|| self.pick_from(&self.ui_regular_ids, base, selector))
                .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
                .or_else(|| self.pick_from(&self.all_ids, base, selector))
                .unwrap_or(FontId(0))
        } else {
            self.pick_from(&self.ui_regular_ids, base, selector)
                .or_else(|| self.pick_from(&self.ui_bold_ids, base, selector))
                .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
                .or_else(|| self.pick_from(&self.all_ids, base, selector))
                .unwrap_or(FontId(0))
        }
    }

    fn select_mono(&self, base: char, selector: Option<char>) -> FontId {
        self.pick_from(&self.mono_ids, base, selector)
            .or_else(|| self.pick_from(&self.ui_regular_ids, base, selector))
            .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
            .or_else(|| self.pick_from(&self.all_ids, base, selector))
            .unwrap_or(FontId(0))
    }
}

#[derive(Clone, Copy)]
enum TextRole {
    Glyph,
    Ui,
    UiBold,
    Mono,
}

struct ShapedSegment {
    font_id: FontId,
    text: String,
    glyphs: Vec<crate::font::ShapedGlyph>,
    advance_pt: f32,
    variations: Vec<FontVariation>,
}

fn shape_mixed_text(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
) -> (Vec<ShapedSegment>, f32) {
    if text.is_empty() {
        return (Vec::new(), 0.0);
    }
    let clusters = split_ivs_clusters(text);
    let mut segs: Vec<ShapedSegment> = Vec::new();
    let mut total_adv = 0.0_f32;

    let mut run_font: Option<FontId> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;

    let mut flush = |segs: &mut Vec<ShapedSegment>,
                     total_adv: &mut f32,
                     fid: FontId,
                     start: usize,
                     end: usize| {
        let slice = &text[start..end];
        let vars: &[FontVariation] = match role {
            TextRole::Glyph => &matcher.glyph_variations[fid.0],
            TextRole::UiBold => &matcher.ui_bold_variations[fid.0],
            TextRole::Ui | TextRole::Mono => &[],
        };
        let shaped = session.shape_run_full(fid, slice, font_size_pt, false, &[], vars, None);
        *total_adv += shaped.advance_pt;
        segs.push(ShapedSegment {
            font_id: fid,
            text: slice.to_owned(),
            glyphs: shaped.glyphs,
            advance_pt: shaped.advance_pt,
            variations: vars.to_vec(),
        });
    };

    for (base, vs, s, e) in clusters {
        let fid = match role {
            TextRole::Glyph => matcher.select_glyph(base, vs),
            TextRole::Ui => matcher.select_ui(base, vs, false),
            TextRole::UiBold => matcher.select_ui(base, vs, true),
            TextRole::Mono => matcher.select_mono(base, vs),
        };
        if run_font == Some(fid) {
            run_end = e;
        } else {
            if let Some(prev) = run_font {
                flush(&mut segs, &mut total_adv, prev, run_start, run_end);
            }
            run_font = Some(fid);
            run_start = s;
            run_end = e;
        }
    }
    if let Some(prev) = run_font {
        flush(&mut segs, &mut total_adv, prev, run_start, run_end);
    }
    (segs, total_adv)
}

fn measure_mixed_text(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let clusters = split_ivs_clusters(text);
    let mut total_adv = 0.0_f32;
    let mut run_font: Option<FontId> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;

    let mut flush = |total_adv: &mut f32, fid: FontId, start: usize, end: usize| {
        let slice = &text[start..end];
        let vars: &[FontVariation] = match role {
            TextRole::Glyph => &matcher.glyph_variations[fid.0],
            TextRole::UiBold => &matcher.ui_bold_variations[fid.0],
            TextRole::Ui | TextRole::Mono => &[],
        };
        *total_adv +=
            session.measure_run_advance_full(fid, slice, font_size_pt, false, &[], vars, None, 0.0);
    };

    for (base, vs, s, e) in clusters {
        let fid = match role {
            TextRole::Glyph => matcher.select_glyph(base, vs),
            TextRole::Ui => matcher.select_ui(base, vs, false),
            TextRole::UiBold => matcher.select_ui(base, vs, true),
            TextRole::Mono => matcher.select_mono(base, vs),
        };
        if run_font == Some(fid) {
            run_end = e;
        } else {
            if let Some(prev) = run_font {
                flush(&mut total_adv, prev, run_start, run_end);
            }
            run_font = Some(fid);
            run_start = s;
            run_end = e;
        }
    }
    if let Some(prev) = run_font {
        flush(&mut total_adv, prev, run_start, run_end);
    }
    total_adv
}

#[allow(clippy::too_many_arguments)]
fn push_segments_linked(
    items: &mut Vec<TaggedDrawItem>,
    tag: SemanticTag,
    segs: Vec<ShapedSegment>,
    mut x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    color: ColorRgba,
    href: Option<&str>,
) {
    for (idx, seg) in segs.into_iter().enumerate() {
        let adv = seg.advance_pt;
        let run_href = if idx == 0 {
            href.map(str::to_owned)
        } else {
            None
        };
        items.push(TaggedDrawItem {
            tag: tag.clone(),
            item: DrawItem::TextRun {
                x,
                baseline_y,
                font_id: seg.font_id,
                font_size_pt,
                color: PaintColor::Rgba(color),
                text: seg.text,
                glyphs: seg.glyphs,
                advance_pt: adv,
                rotation_deg: 0.0,
                href: run_href,
                font_variations: seg.variations,
                lang: None,
            },
        });
        x += adv;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    color: ColorRgba,
) -> f32 {
    draw_text_linked(
        items,
        matcher,
        session,
        tag,
        role,
        text,
        x,
        baseline_y,
        font_size_pt,
        color,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_text_linked(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    color: ColorRgba,
    href: Option<&str>,
) -> f32 {
    let (segs, adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    push_segments_linked(items, tag, segs, x, baseline_y, font_size_pt, color, href);
    adv
}

#[allow(clippy::too_many_arguments)]
fn draw_text_right(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    right_x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    color: ColorRgba,
) -> f32 {
    let (segs, adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    push_segments_linked(
        items,
        tag,
        segs,
        right_x - adv,
        baseline_y,
        font_size_pt,
        color,
        None,
    );
    adv
}

#[allow(clippy::too_many_arguments)]
fn draw_text_centered(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    center_x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    color: ColorRgba,
) -> f32 {
    let (segs, adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    push_segments_linked(
        items,
        tag,
        segs,
        center_x - adv * 0.5,
        baseline_y,
        font_size_pt,
        color,
        None,
    );
    adv
}

#[allow(clippy::too_many_arguments)]
fn draw_text_fit(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    max_w: f32,
    color: ColorRgba,
) -> f32 {
    let (mut segs, mut adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    let mut actual_fs = font_size_pt;
    if max_w > 0.0 && adv > max_w {
        let scale = (max_w / adv).clamp(0.70, 1.0);
        actual_fs = font_size_pt * scale;
        (segs, adv) = shape_mixed_text(matcher, session, role, text, actual_fs);
    }
    push_segments_linked(items, tag, segs, x, baseline_y, actual_fs, color, None);
    adv
}

#[allow(clippy::too_many_arguments)]
fn draw_text_right_fit(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    right_x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    max_w: f32,
    color: ColorRgba,
) -> f32 {
    let (mut segs, mut adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    let mut actual_fs = font_size_pt;
    if max_w > 0.0 && adv > max_w {
        let scale = (max_w / adv).clamp(0.70, 1.0);
        actual_fs = font_size_pt * scale;
        (segs, adv) = shape_mixed_text(matcher, session, role, text, actual_fs);
    }
    push_segments_linked(
        items,
        tag,
        segs,
        right_x - adv,
        baseline_y,
        actual_fs,
        color,
        None,
    );
    adv
}

#[allow(clippy::too_many_arguments)]
fn draw_text_centered_fit(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    tag: SemanticTag,
    role: TextRole,
    text: &str,
    center_x: f32,
    baseline_y: f32,
    font_size_pt: f32,
    max_w: f32,
    color: ColorRgba,
    href: Option<&str>,
) -> f32 {
    let (mut segs, mut adv) = shape_mixed_text(matcher, session, role, text, font_size_pt);
    let mut actual_fs = font_size_pt;
    if max_w > 0.0 && adv > max_w {
        let scale = (max_w / adv).clamp(0.70, 1.0);
        actual_fs = font_size_pt * scale;
        (segs, adv) = shape_mixed_text(matcher, session, role, text, actual_fs);
    }
    push_segments_linked(
        items,
        tag,
        segs,
        center_x - adv * 0.5,
        baseline_y,
        actual_fs,
        color,
        href,
    );
    adv
}

/// Center a specimen glyph visually inside `(box_x, box_y, box_w, box_h)` using font metrics.
#[allow(clippy::too_many_arguments)]
fn draw_glyph_centered_in_box(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    glyph: &str,
    box_x: f32,
    box_y: f32,
    box_w: f32,
    box_h: f32,
    font_size_pt: f32,
    color: ColorRgba,
    href: Option<&str>,
) {
    if glyph.is_empty() {
        return;
    }
    let (segs, adv) = shape_mixed_text(matcher, session, TextRole::Glyph, glyph, font_size_pt);
    let fid = segs.first().map(|s| s.font_id).unwrap_or(FontId(0));
    let m = matcher.fonts.metrics(fid, font_size_pt);
    // Optical vertical center between ascent and descent.
    let baseline_y = box_y + box_h * 0.5 + (m.ascent_pt - m.descent_pt) * 0.5;
    let x = box_x + (box_w - adv) * 0.5;
    push_segments_linked(
        items,
        SemanticTag::Paragraph,
        segs,
        x,
        baseline_y,
        font_size_pt,
        color,
        href,
    );
}

fn push_rect(
    items: &mut Vec<TaggedDrawItem>,
    rect: RectPt,
    fill: Option<ColorRgba>,
    stroke: Option<(ColorRgba, f32)>,
) {
    if fill.is_none() && stroke.is_none() {
        return;
    }
    items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::Rect {
            rect,
            fill: fill.map(PaintColor::Rgba),
            stroke: stroke.map(|(c, w)| (PaintColor::Rgba(c), w)),
        },
    });
}

fn push_line(
    items: &mut Vec<TaggedDrawItem>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: ColorRgba,
    width_pt: f32,
) {
    items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            color: PaintColor::Rgba(color),
            width_pt,
        },
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_chrome(
    items: &mut Vec<TaggedDrawItem>,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    page_size: PageSize,
    margins: PhysicalEdges<f32>,
    section_title: &str,
    range_label: &str,
    thumb_label: &str,
    thumb_slot: usize,
    total_sections: usize,
    page_num: usize,
) {
    let left_x = margins.left;
    let right_x = page_size.width_pt - margins.right;
    let header_y = (margins.top - 10.0).max(16.0);

    // Running header text + hairline rule
    draw_text(
        items,
        matcher,
        session,
        SemanticTag::Artifact,
        TextRole::UiBold,
        section_title,
        left_x,
        header_y,
        7.0,
        COLOR_ACCENT,
    );
    if !range_label.is_empty() {
        draw_text_right(
            items,
            matcher,
            session,
            SemanticTag::Artifact,
            TextRole::Mono,
            range_label,
            right_x,
            header_y,
            6.5,
            COLOR_MUTED,
        );
    }
    push_line(
        items,
        left_x,
        header_y + 4.0,
        right_x,
        header_y + 4.0,
        COLOR_ACCENT,
        0.65,
    );

    // Outer-edge thumb index tab
    if !thumb_label.is_empty() {
        let usable_h = (page_size.height_pt - margins.top - margins.bottom - 24.0).max(60.0);
        let tab_h = (usable_h / total_sections.max(4) as f32).clamp(32.0, 62.0);
        let tab_y = margins.top + 8.0 + (thumb_slot as f32) * (tab_h + 6.0);
        let tab_w = 18.0_f32;
        let tab_x = page_size.width_pt - tab_w;
        push_rect(
            items,
            RectPt {
                x: tab_x,
                y: tab_y,
                w: tab_w,
                h: tab_h,
            },
            Some(COLOR_ACCENT),
            None,
        );
        // Stack chars vertically inside the outer-edge tab for crisp reading.
        let chars: Vec<char> = thumb_label.chars().collect();
        let fs = 6.2_f32;
        let step = 8.4_f32;
        let total_txt_h = chars.len() as f32 * step;
        let mut cy = tab_y + (tab_h - total_txt_h) * 0.5 + 6.6;
        for ch in chars {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            draw_text_centered(
                items,
                matcher,
                session,
                SemanticTag::Artifact,
                TextRole::UiBold,
                s,
                tab_x + tab_w * 0.5,
                cy,
                fs,
                COLOR_WHITE,
            );
            cy += step;
        }
    }

    // Footer folio
    let footer_y = page_size.height_pt - margins.bottom * 0.45;
    draw_text_centered(
        items,
        matcher,
        session,
        SemanticTag::Artifact,
        TextRole::Mono,
        &format!("— {page_num} —"),
        page_size.width_pt * 0.5,
        footer_y,
        7.0,
        COLOR_MUTED,
    );
}

fn new_page(
    page_number: usize,
    page_size: PageSize,
    margins: PhysicalEdges<f32>,
    items: Vec<TaggedDrawItem>,
) -> PageFragment {
    PageFragment {
        page_number,
        display_page_number: page_number,
        page_counter_style: None,
        page_name: None,
        size: page_size,
        margin_pt: margins,
        bleed_pt: 0.0,
        marks: PageMarks::default(),
        marks_style: crate::style::MarkStyle::default(),
        fold_marks_x_pt: Vec::new(),
        baseline_grid_pt: None,
        items,
    }
}

fn build_cover_page(
    doc: &CatalogDocument,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    page_size: PageSize,
    margins: PhysicalEdges<f32>,
) -> PageFragment {
    let mut items = Vec::new();
    let w = page_size.width_pt;
    let h = page_size.height_pt;
    let content_x = margins.left + 12.0;
    let content_w = w - margins.left - margins.right - 24.0;

    // Deep indigo top band
    push_rect(
        items.as_mut(),
        RectPt {
            x: 0.0,
            y: 0.0,
            w,
            h: 22.0,
        },
        Some(COLOR_ACCENT),
        None,
    );
    // Thin warm-gold accent bar
    push_rect(
        items.as_mut(),
        RectPt {
            x: 0.0,
            y: 22.0,
            w,
            h: 3.0,
        },
        Some(COLOR_GOLD),
        None,
    );

    // Kicker
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Paragraph,
        TextRole::UiBold,
        "REPERTOIRE & VARIANT SPECIMEN CATALOG",
        content_x,
        78.0,
        8.5,
        COLOR_GOLD,
    );

    // Title (width-measured, word-aware wrapping honoring explicit newlines)
    let mut ty = 114.0;
    for chunk in wrap_text_to_width(
        matcher,
        session,
        TextRole::UiBold,
        &doc.title,
        23.0,
        content_w,
    ) {
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Heading(1),
            TextRole::UiBold,
            &chunk,
            content_x,
            ty,
            23.0,
            COLOR_ACCENT,
        );
        ty += 33.0;
    }

    if !doc.subtitle.is_empty() {
        for chunk in wrap_text_to_width(
            matcher,
            session,
            TextRole::Ui,
            &doc.subtitle,
            10.5,
            content_w,
        ) {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                &chunk,
                content_x,
                ty + 4.0,
                10.5,
                COLOR_MUTED,
            );
            ty += 16.0;
        }
        ty += 6.0;
    }

    if !doc.edition.is_empty() {
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Mono,
            &doc.edition,
            content_x,
            ty + 8.0,
            8.5,
            COLOR_FAINT,
        );
        ty += 20.0;
    }

    push_line(
        &mut items,
        content_x,
        ty + 14.0,
        content_x + content_w,
        ty + 14.0,
        COLOR_ACCENT,
        1.0,
    );

    // Decorative specimen showcase strip (first 6 available glyphs from sections)
    let mut showcase: Vec<(&str, &str, CatalogTone)> = Vec::new();
    for sec in &doc.sections {
        if showcase.len() >= 6 {
            break;
        }
        match sec {
            CatalogSection::Grid { entries, .. } => {
                for e in entries.iter().take(2) {
                    if showcase.len() < 6 {
                        showcase.push((&e.glyph, &e.id, e.tone));
                    }
                }
            }
            CatalogSection::VariantGroups { groups, .. } => {
                for g in groups.iter().take(2) {
                    if showcase.len() < 6 {
                        showcase.push((&g.head_glyph, &g.head_codepoint, CatalogTone::Default));
                    }
                }
            }
        }
    }
    if !showcase.is_empty() {
        let strip_y = ty + 38.0;
        let gap = 10.0;
        let tile_w = (content_w - gap * (showcase.len() - 1) as f32) / showcase.len() as f32;
        let tile_h = 84.0;
        for (idx, (g, label, tone)) in showcase.iter().enumerate() {
            let tx = content_x + idx as f32 * (tile_w + gap);
            push_rect(
                &mut items,
                RectPt {
                    x: tx,
                    y: strip_y,
                    w: tile_w,
                    h: tile_h,
                },
                Some(tone.card_bg()),
                Some((COLOR_BORDER, 0.7)),
            );
            push_rect(
                &mut items,
                RectPt {
                    x: tx,
                    y: strip_y,
                    w: tile_w,
                    h: 13.0,
                },
                Some(tone.header_band_bg()),
                None,
            );
            draw_text_centered(
                &mut items,
                matcher,
                session,
                SemanticTag::Artifact,
                TextRole::Mono,
                label,
                tx + tile_w * 0.5,
                strip_y + 9.2,
                5.4,
                tone.badge_color(),
            );
            draw_glyph_centered_in_box(
                &mut items,
                matcher,
                session,
                g,
                tx,
                strip_y + 13.0,
                tile_w,
                tile_h - 13.0,
                32.0,
                COLOR_INK,
                None,
            );
        }
        ty = strip_y + tile_h + 24.0;
    } else {
        ty += 40.0;
    }

    // Section summary table (clickable internal links to each section start page)
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Heading(2),
        TextRole::UiBold,
        "収録構成",
        content_x,
        ty + 12.0,
        10.5,
        COLOR_ACCENT,
    );
    let mut sy = ty + 24.0;
    push_line(
        &mut items,
        content_x,
        sy,
        content_x + content_w,
        sy,
        COLOR_ACCENT,
        0.7,
    );
    for (idx, sec) in doc.sections.iter().enumerate() {
        let (title, subtitle, count_str) = match sec {
            CatalogSection::Grid {
                title,
                subtitle,
                entries,
                ..
            } => (
                title.as_str(),
                subtitle.as_str(),
                format!("{} 字", entries.len()),
            ),
            CatalogSection::VariantGroups {
                title,
                subtitle,
                groups,
                ..
            } => {
                let total_members: usize = groups.iter().map(|g| g.members.len()).sum();
                (
                    title.as_str(),
                    subtitle.as_str(),
                    format!("{} グループ（計 {} 字）", groups.len(), total_members),
                )
            }
        };
        let row_h = if subtitle.is_empty() { 26.0 } else { 36.0 };
        if idx % 2 == 1 {
            push_rect(
                &mut items,
                RectPt {
                    x: content_x,
                    y: sy,
                    w: content_w,
                    h: row_h,
                },
                Some(COLOR_ACCENT_BG),
                None,
            );
        }
        let sec_href = format!("#sec-{idx}");
        draw_text_linked(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::UiBold,
            title,
            content_x + 8.0,
            sy + 15.0,
            9.0,
            COLOR_INK,
            Some(&sec_href),
        );
        draw_text_right(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Ui,
            &count_str,
            content_x + content_w - 8.0,
            sy + 15.0,
            8.5,
            COLOR_ACCENT,
        );
        if !subtitle.is_empty() {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                subtitle,
                content_x + 8.0,
                sy + 28.0,
                7.2,
                COLOR_MUTED,
            );
        }
        sy += row_h;
        push_line(
            &mut items,
            content_x,
            sy,
            content_x + content_w,
            sy,
            COLOR_BORDER,
            0.4,
        );
    }

    // Legend row
    let ly = sy + 26.0;
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Heading(2),
        TextRole::UiBold,
        "カード色凡例",
        content_x,
        ly,
        9.5,
        COLOR_ACCENT,
    );
    let legend = [
        (CatalogTone::Default, "基底 / 標準（MJ等）"),
        (CatalogTone::Ivs, "異体字セレクタ（IVS）"),
        (CatalogTone::Gj, "追加文字（GJ・暫定私用）"),
        (CatalogTone::Compat, "CJK互換漢字（正規化注意）"),
    ];
    let lw = content_w / legend.len() as f32;
    for (i, (tone, label)) in legend.iter().enumerate() {
        let lx = content_x + i as f32 * lw;
        push_rect(
            &mut items,
            RectPt {
                x: lx,
                y: ly + 10.0,
                w: 14.0,
                h: 11.0,
            },
            Some(tone.card_bg()),
            Some((COLOR_BORDER, 0.5)),
        );
        push_rect(
            &mut items,
            RectPt {
                x: lx,
                y: ly + 10.0,
                w: 14.0,
                h: 3.5,
            },
            Some(tone.header_band_bg()),
            None,
        );
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Ui,
            label,
            lx + 19.0,
            ly + 18.5,
            6.8,
            COLOR_MUTED,
        );
    }

    // License / attribution note box near bottom
    if !doc.license_note.is_empty() {
        let lines = wrap_text_to_width(
            matcher,
            session,
            TextRole::Ui,
            &doc.license_note,
            6.8,
            (content_w - 20.0).max(40.0),
        );
        let box_h = 26.0 + lines.len() as f32 * 10.5;
        let box_y = h - margins.bottom - box_h - 14.0;
        push_rect(
            &mut items,
            RectPt {
                x: content_x,
                y: box_y,
                w: content_w,
                h: box_h,
            },
            Some(COLOR_GOLD_BG),
            Some((COLOR_GOLD, 0.6)),
        );
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::UiBold,
            "出典・利用条件",
            content_x + 10.0,
            box_y + 13.0,
            7.5,
            COLOR_GOLD,
        );
        let mut ny = box_y + 25.0;
        for line in lines {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                &line,
                content_x + 10.0,
                ny,
                6.8,
                COLOR_MUTED,
            );
            ny += 10.5;
        }
    }

    new_page(1, page_size, margins, items)
}

fn is_kinsoku_head(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    matches!(
        ch,
        '、' | '。'
            | '・'
            | '：'
            | '；'
            | '！'
            | '？'
            | '）'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〉'
            | '》'
            | '，'
            | '．'
            | 'ー'
            | '〜'
            | '…'
            | ')'
            | ']'
            | '}'
            | ','
            | '.'
            | ':'
            | ';'
            | '!'
            | '?'
    )
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '+' | '.' | '/' | ':' | '#')
}

/// Tokenize a single line into atomic wrapping units: ASCII word-like runs (never split mid-word)
/// plus trailing ASCII spaces, or individual non-ASCII characters (with any following variation selector).
fn tokenize_for_wrap(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_ascii_word_char(ch) {
            let mut tok = String::new();
            tok.push(ch);
            while let Some(&next) = chars.peek() {
                if is_ascii_word_char(next) {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            while let Some(&next) = chars.peek() {
                if next == ' ' {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            tokens.push(tok);
        } else if ch == ' ' {
            let mut tok = String::from(' ');
            while let Some(&next) = chars.peek() {
                if next == ' ' {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            tokens.push(tok);
        } else {
            let mut tok = String::new();
            tok.push(ch);
            if let Some(&next) = chars.peek()
                && is_variation_selector(next)
            {
                tok.push(next);
                let _ = chars.next();
            }
            tokens.push(tok);
        }
    }
    tokens
}

fn wrap_text_to_width(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
    max_width_pt: f32,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let tokens = tokenize_for_wrap(line);
        let mut cur_tokens: Vec<String> = Vec::new();
        for tok in tokens {
            let trimmed_tok = tok.trim_end();
            let mut candidate = String::new();
            for t in &cur_tokens {
                candidate.push_str(t);
            }
            candidate.push_str(trimmed_tok);
            let width = measure_mixed_text(matcher, session, role, &candidate, font_size_pt);
            if width > max_width_pt && !cur_tokens.is_empty() {
                if is_kinsoku_head(trimmed_tok)
                    && cur_tokens.len() > 1
                    && let Some(carried) = cur_tokens.pop()
                {
                    let finished: String = cur_tokens.drain(..).collect();
                    let finished = finished.trim_end().to_owned();
                    if !finished.is_empty() {
                        out.push(finished);
                    }
                    cur_tokens.push(carried);
                    cur_tokens.push(tok);
                } else {
                    let finished: String = cur_tokens.drain(..).collect();
                    let finished = finished.trim_end().to_owned();
                    if !finished.is_empty() {
                        out.push(finished);
                    }
                    let start_tok = tok.trim_start().to_owned();
                    if !start_tok.is_empty() {
                        cur_tokens.push(start_tok);
                    }
                }
            } else {
                cur_tokens.push(tok);
            }
        }
        let tail: String = cur_tokens.into_iter().collect();
        let tail = tail.trim_end().to_owned();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

/// Paginate a [`CatalogDocument`] directly into a deterministic [`FragmentTree`].
pub fn paginate_catalog(
    doc: &CatalogDocument,
    fonts: &FontBundle,
) -> Result<FragmentTree, TypesetError> {
    if fonts.is_empty() {
        return Err(TypesetError::NoFontsLoaded);
    }
    let matcher = CatalogFontMatcher::new(fonts, &doc.typography);
    let mut session = fonts.shaping_session();
    let page_size = doc.page.resolve_page_size();
    let margins = doc.page.margins_pt();
    let total_sections = doc.sections.len();

    let mut pages = Vec::new();
    let mut outlines = Vec::new();
    let mut anchors: BTreeMap<String, AnchorTarget> = BTreeMap::new();

    pages.push(build_cover_page(
        doc,
        &matcher,
        &mut session,
        page_size,
        margins,
    ));

    let body_top = margins.top + 8.0;
    let body_left = margins.left;
    let body_w = (page_size.width_pt - margins.left - margins.right).max(100.0);
    let body_h = (page_size.height_pt - body_top - margins.bottom - 10.0).max(100.0);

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
            } => {
                outlines.push(OutlineEntry {
                    level: 1,
                    title: title.clone(),
                    page_index: section_start_page,
                    y_pt: margins.top,
                    html_id: Some(format!("sec-{sec_idx}")),
                    open: None,
                });
                let cols = columns.unwrap_or(doc.page.columns).max(1);
                let rws = rows.unwrap_or(doc.page.rows).max(1);
                let per_page = cols * rws;
                let cell_w = body_w / cols as f32;
                let cell_h = body_h / rws as f32;
                let header_h = (cell_h * 0.165).clamp(10.0, 12.5);
                let footer_h = (cell_h * 0.30).clamp(18.0, 23.0);
                let glyph_box_h = (cell_h - header_h - footer_h).max(20.0);
                let glyph_fs = doc
                    .typography
                    .glyph_size_pt
                    .min(glyph_box_h * 0.72)
                    .min(cell_w * 0.62);

                for chunk in entries.chunks(per_page) {
                    let page_num = pages.len() + 1;
                    let mut items = Vec::with_capacity(chunk.len() * 8 + 16);
                    let first_id = chunk.first().map(|e| e.id.as_str()).unwrap_or("");
                    let last_id = chunk.last().map(|e| e.id.as_str()).unwrap_or("");
                    let range = if !first_id.is_empty() && first_id != last_id {
                        format!("{first_id} – {last_id}")
                    } else {
                        first_id.to_owned()
                    };

                    draw_chrome(
                        &mut items,
                        &matcher,
                        &mut session,
                        page_size,
                        margins,
                        title,
                        &range,
                        thumb_label,
                        sec_idx,
                        total_sections,
                        page_num,
                    );

                    // 1. Cell fills + header bands
                    for (i, entry) in chunk.iter().enumerate() {
                        let r = i / cols;
                        let c = i % cols;
                        let x = body_left + c as f32 * cell_w;
                        let y = body_top + r as f32 * cell_h;
                        if entry.tone != CatalogTone::Default {
                            push_rect(
                                &mut items,
                                RectPt {
                                    x,
                                    y,
                                    w: cell_w,
                                    h: cell_h,
                                },
                                Some(entry.tone.card_bg()),
                                None,
                            );
                        }
                        push_rect(
                            &mut items,
                            RectPt {
                                x,
                                y,
                                w: cell_w,
                                h: header_h,
                            },
                            Some(entry.tone.header_band_bg()),
                            None,
                        );
                    }

                    // 2. Single batched path for subtle center crosshairs inside occupied glyph boxes
                    let mut guide_cmds = Vec::with_capacity(chunk.len() * 4);
                    for i in 0..chunk.len() {
                        let r = i / cols;
                        let c = i % cols;
                        let gx = body_left + c as f32 * cell_w;
                        let gy = body_top + r as f32 * cell_h + header_h;
                        let cx = gx + cell_w * 0.5;
                        let cy = gy + glyph_box_h * 0.5;
                        let pad = 6.0;
                        guide_cmds.push(PathCommand::MoveTo { x: gx + pad, y: cy });
                        guide_cmds.push(PathCommand::LineTo {
                            x: gx + cell_w - pad,
                            y: cy,
                        });
                        guide_cmds.push(PathCommand::MoveTo { x: cx, y: gy + 3.0 });
                        guide_cmds.push(PathCommand::LineTo {
                            x: cx,
                            y: gy + glyph_box_h - 3.0,
                        });
                    }
                    if !guide_cmds.is_empty() {
                        items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::Path {
                                commands: guide_cmds,
                                fill: None,
                                stroke: Some((PaintColor::Rgba(COLOR_GUIDE), 0.3)),
                            },
                        });
                    }

                    // 3. Single batched path for all internal grid rules + crisp outer border
                    let rows_used = chunk.len().div_ceil(cols);
                    let used_h = rows_used as f32 * cell_h;
                    let mut rule_cmds = Vec::with_capacity((cols + rows_used + 2) * 2);
                    for c in 1..cols {
                        let x = body_left + c as f32 * cell_w;
                        rule_cmds.push(PathCommand::MoveTo { x, y: body_top });
                        rule_cmds.push(PathCommand::LineTo {
                            x,
                            y: body_top + used_h,
                        });
                    }
                    for r in 1..rows_used {
                        let y = body_top + r as f32 * cell_h;
                        rule_cmds.push(PathCommand::MoveTo { x: body_left, y });
                        rule_cmds.push(PathCommand::LineTo {
                            x: body_left + body_w,
                            y,
                        });
                    }
                    // Header band separator hairlines
                    for r in 0..rows_used {
                        let y = body_top + r as f32 * cell_h + header_h;
                        rule_cmds.push(PathCommand::MoveTo { x: body_left, y });
                        rule_cmds.push(PathCommand::LineTo {
                            x: body_left + body_w,
                            y,
                        });
                    }
                    if !rule_cmds.is_empty() {
                        items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::Path {
                                commands: rule_cmds,
                                fill: None,
                                stroke: Some((PaintColor::Rgba(COLOR_BORDER), 0.4)),
                            },
                        });
                    }
                    push_rect(
                        &mut items,
                        RectPt {
                            x: body_left,
                            y: body_top,
                            w: body_w,
                            h: used_h,
                        },
                        None,
                        Some((COLOR_ACCENT, 0.75)),
                    );

                    // 4. Card text & large specimen glyphs
                    for (i, entry) in chunk.iter().enumerate() {
                        let r = i / cols;
                        let c = i % cols;
                        let x = body_left + c as f32 * cell_w;
                        let y = body_top + r as f32 * cell_h;

                        if !entry.id.is_empty() {
                            anchors.entry(entry.id.clone()).or_insert(AnchorTarget {
                                page_index: page_num - 1,
                                display_page_number: page_num,
                                y_pt: y,
                            });
                        }
                        if let Some(ref label) = entry.outline_marker {
                            outlines.push(OutlineEntry {
                                level: 2,
                                title: label.clone(),
                                page_index: page_num - 1,
                                y_pt: y,
                                html_id: (!entry.id.is_empty()).then(|| entry.id.clone()),
                                open: None,
                            });
                        }

                        draw_text(
                            &mut items,
                            &matcher,
                            &mut session,
                            SemanticTag::Paragraph,
                            TextRole::UiBold,
                            &entry.id,
                            x + 2.8,
                            y + header_h - 3.0,
                            4.9,
                            COLOR_INK,
                        );
                        if !entry.badge.is_empty() {
                            draw_text_right(
                                &mut items,
                                &matcher,
                                &mut session,
                                SemanticTag::Paragraph,
                                TextRole::UiBold,
                                &entry.badge,
                                x + cell_w - 2.6,
                                y + header_h - 3.0,
                                4.5,
                                entry.tone.badge_color(),
                            );
                        }
                        draw_glyph_centered_in_box(
                            &mut items,
                            &matcher,
                            &mut session,
                            &entry.glyph,
                            x,
                            y + header_h,
                            cell_w,
                            glyph_box_h,
                            glyph_fs,
                            COLOR_INK,
                            None,
                        );
                        let fy = y + header_h + glyph_box_h;
                        let cp_y = if entry.sub_line.is_empty() {
                            fy + footer_h * 0.56
                        } else {
                            fy + footer_h * 0.42
                        };
                        draw_text_centered_fit(
                            &mut items,
                            &matcher,
                            &mut session,
                            SemanticTag::Paragraph,
                            TextRole::Mono,
                            &entry.codepoint,
                            x + cell_w * 0.5,
                            cp_y,
                            4.55,
                            cell_w - 4.0,
                            COLOR_INK,
                            None,
                        );
                        if !entry.sub_line.is_empty() {
                            let sub_href =
                                entry.group_key.as_ref().map(|gk| format!("#group-{gk}"));
                            draw_text_centered_fit(
                                &mut items,
                                &matcher,
                                &mut session,
                                SemanticTag::Paragraph,
                                TextRole::Ui,
                                &entry.sub_line,
                                x + cell_w * 0.5,
                                fy + footer_h * 0.80,
                                4.55,
                                cell_w - 4.0,
                                COLOR_MUTED,
                                sub_href.as_deref(),
                            );
                        }
                    }

                    pages.push(new_page(page_num, page_size, margins, items));
                }
            }
            CatalogSection::VariantGroups {
                title,
                thumb_label,
                chips_per_row,
                compact_columns,
                groups,
                ..
            } => {
                outlines.push(OutlineEntry {
                    level: 1,
                    title: title.clone(),
                    page_index: section_start_page,
                    y_pt: margins.top,
                    html_id: Some(format!("sec-{sec_idx}")),
                    open: None,
                });
                let cpr = chips_per_row.unwrap_or(8).max(1);
                let chip_gap = 3.2_f32;
                let chip_w = (body_w - chip_gap * (cpr - 1) as f32) / cpr as f32;
                let chip_h = 52.0_f32;
                let band_h = 22.0_f32;
                let group_gap = 12.0_f32;

                let mut cur_items: Vec<TaggedDrawItem> = Vec::new();
                let mut cur_y = body_top;
                let mut page_first_head = String::new();
                let mut page_last_head = String::new();

                let flush_page =
                    |pages: &mut Vec<PageFragment>,
                     cur_items: &mut Vec<TaggedDrawItem>,
                     first: &mut String,
                     last: &mut String,
                     session: &mut ShapingSession<'_>| {
                        if cur_items.is_empty() {
                            return;
                        }
                        let page_num = pages.len() + 1;
                        let range = if !first.is_empty() && first != last {
                            format!("{first} … {last}")
                        } else {
                            first.clone()
                        };
                        let mut final_items = Vec::with_capacity(cur_items.len() + 16);
                        draw_chrome(
                            &mut final_items,
                            &matcher,
                            session,
                            page_size,
                            margins,
                            title,
                            &range,
                            thumb_label,
                            sec_idx,
                            total_sections,
                            page_num,
                        );
                        final_items.append(cur_items);
                        pages.push(new_page(page_num, page_size, margins, final_items));
                        first.clear();
                        last.clear();
                    };

                let draw_band = |items: &mut Vec<TaggedDrawItem>,
                                 y: f32,
                                 g: &VariantGroup,
                                 cont: bool,
                                 session: &mut ShapingSession<'_>| {
                    push_rect(
                        items,
                        RectPt {
                            x: body_left,
                            y,
                            w: body_w,
                            h: band_h,
                        },
                        Some(COLOR_ACCENT_BG),
                        None,
                    );
                    push_rect(
                        items,
                        RectPt {
                            x: body_left,
                            y,
                            w: 3.0,
                            h: band_h,
                        },
                        Some(COLOR_ACCENT),
                        None,
                    );
                    push_line(
                        items,
                        body_left,
                        y + band_h,
                        body_left + body_w,
                        y + band_h,
                        COLOR_ACCENT,
                        0.6,
                    );
                    let gx_adv = draw_text(
                        items,
                        &matcher,
                        session,
                        SemanticTag::Heading(2),
                        TextRole::Glyph,
                        &g.head_glyph,
                        body_left + 8.0,
                        y + band_h - 5.5,
                        14.0,
                        COLOR_INK,
                    );
                    let mut cx = body_left + 8.0 + gx_adv + 7.0;
                    let cp_adv = draw_text(
                        items,
                        &matcher,
                        session,
                        SemanticTag::Paragraph,
                        TextRole::Mono,
                        &g.head_codepoint,
                        cx,
                        y + band_h - 7.0,
                        7.5,
                        COLOR_ACCENT,
                    );
                    cx += cp_adv + 7.0;
                    let lbl = if cont {
                        format!("{}（承前）", g.head_label)
                    } else {
                        g.head_label.clone()
                    };
                    if !lbl.is_empty() {
                        draw_text(
                            items,
                            &matcher,
                            session,
                            SemanticTag::Paragraph,
                            TextRole::UiBold,
                            &lbl,
                            cx,
                            y + band_h - 7.0,
                            7.2,
                            COLOR_MUTED,
                        );
                    }
                    let right_text = if g.note.is_empty() {
                        format!("{} 字", g.members.len())
                    } else {
                        format!("{}　|　{} 字", g.note, g.members.len())
                    };
                    draw_text_right(
                        items,
                        &matcher,
                        session,
                        SemanticTag::Paragraph,
                        TextRole::Ui,
                        &right_text,
                        body_left + body_w - 7.0,
                        y + band_h - 7.0,
                        6.8,
                        COLOR_MUTED,
                    );
                };

                let compact_band_h = 20.0_f32;
                let compact_chip_gap_top = 3.5_f32;
                let compact_chip_h = 50.0_f32;
                let compact_row_h = compact_band_h + compact_chip_gap_top + compact_chip_h;
                let compact_row_gap = 9.0_f32;
                let mut compact_buf: Vec<&VariantGroup> = Vec::new();
                let mut compact_lanes: usize = 0;

                let flush_compact_row =
                    |pages: &mut Vec<PageFragment>,
                     cur_items: &mut Vec<TaggedDrawItem>,
                     cur_y: &mut f32,
                     first: &mut String,
                     last: &mut String,
                     anchors: &mut BTreeMap<String, AnchorTarget>,
                     outlines: &mut Vec<OutlineEntry>,
                     buf: &mut Vec<&VariantGroup>,
                     lanes: usize,
                     session: &mut ShapingSession<'_>| {
                        if buf.is_empty() || lanes == 0 {
                            return;
                        }
                        if *cur_y + compact_row_h > body_top + body_h && !cur_items.is_empty() {
                            flush_page(pages, cur_items, first, last, session);
                            *cur_y = body_top;
                        }
                        let col_gap = if lanes == 3 { 8.0_f32 } else { 10.0_f32 };
                        let slot_w = (body_w - col_gap * (lanes - 1) as f32) / lanes as f32;
                        let row_y = *cur_y;
                        let page_idx = pages.len();

                        for (slot_idx, g) in buf.iter().enumerate() {
                            let sx = body_left + slot_idx as f32 * (slot_w + col_gap);
                            let group_anchor = format!("group-{}", g.head_codepoint);
                            anchors.entry(group_anchor.clone()).or_insert(AnchorTarget {
                                page_index: page_idx,
                                display_page_number: page_idx + 1,
                                y_pt: row_y,
                            });
                            if let Some(ref label) = g.outline_marker {
                                outlines.push(OutlineEntry {
                                    level: 2,
                                    title: label.clone(),
                                    page_index: page_idx,
                                    y_pt: row_y,
                                    html_id: Some(group_anchor),
                                    open: None,
                                });
                            }
                            if first.is_empty() {
                                *first = g.head_glyph.clone();
                            }
                            *last = g.head_glyph.clone();

                            // Compact group header band
                            push_rect(
                                cur_items,
                                RectPt {
                                    x: sx,
                                    y: row_y,
                                    w: slot_w,
                                    h: compact_band_h,
                                },
                                Some(COLOR_ACCENT_BG),
                                None,
                            );
                            push_rect(
                                cur_items,
                                RectPt {
                                    x: sx,
                                    y: row_y,
                                    w: 2.5,
                                    h: compact_band_h,
                                },
                                Some(COLOR_ACCENT),
                                None,
                            );
                            push_line(
                                cur_items,
                                sx,
                                row_y + compact_band_h,
                                sx + slot_w,
                                row_y + compact_band_h,
                                COLOR_ACCENT,
                                0.5,
                            );
                            let gx_adv = draw_text(
                                cur_items,
                                &matcher,
                                session,
                                SemanticTag::Heading(2),
                                TextRole::Glyph,
                                &g.head_glyph,
                                sx + 6.0,
                                row_y + compact_band_h - 5.0,
                                13.0,
                                COLOR_INK,
                            );
                            let mut hx = sx + 6.0 + gx_adv + 5.0;
                            let cp_adv = draw_text(
                                cur_items,
                                &matcher,
                                session,
                                SemanticTag::Paragraph,
                                TextRole::Mono,
                                &g.head_codepoint,
                                hx,
                                row_y + compact_band_h - 6.3,
                                6.8,
                                COLOR_ACCENT,
                            );
                            hx += cp_adv + 5.0;
                            if !g.head_label.is_empty() {
                                let lbl_adv = draw_text(
                                    cur_items,
                                    &matcher,
                                    session,
                                    SemanticTag::Paragraph,
                                    TextRole::UiBold,
                                    &g.head_label,
                                    hx,
                                    row_y + compact_band_h - 6.3,
                                    6.4,
                                    COLOR_MUTED,
                                );
                                hx += lbl_adv;
                            }
                            let short_right = format!("{}字", g.members.len());
                            let right_text = if lanes == 2 && !g.note.is_empty() {
                                let full_right = format!("{} | {}字", g.note, g.members.len());
                                let full_w = measure_mixed_text(
                                    &matcher,
                                    session,
                                    TextRole::Ui,
                                    &full_right,
                                    6.2,
                                );
                                if hx + 6.0 + full_w <= sx + slot_w - 5.0 {
                                    full_right
                                } else {
                                    short_right
                                }
                            } else {
                                short_right
                            };
                            draw_text_right(
                                cur_items,
                                &matcher,
                                session,
                                SemanticTag::Paragraph,
                                TextRole::Ui,
                                &right_text,
                                sx + slot_w - 5.0,
                                row_y + compact_band_h - 6.3,
                                6.2,
                                COLOR_MUTED,
                            );

                            // Compact chip row inside slot
                            let chip_gap_c = 2.0_f32;
                            let chips_fit = if lanes == 3 {
                                3
                            } else {
                                g.members.len().max(4)
                            };
                            let cc_w =
                                (slot_w - chip_gap_c * (chips_fit - 1) as f32) / chips_fit as f32;
                            let g_fs = if lanes == 3 {
                                17.5_f32
                            } else if chips_fit >= 5 {
                                17.0_f32
                            } else {
                                18.5_f32
                            };
                            let cy = row_y + compact_band_h + compact_chip_gap_top;
                            for (c, member) in g.members.iter().enumerate() {
                                let cx = sx + c as f32 * (cc_w + chip_gap_c);
                                push_rect(
                                    cur_items,
                                    RectPt {
                                        x: cx,
                                        y: cy,
                                        w: cc_w,
                                        h: compact_chip_h,
                                    },
                                    Some(member.tone.card_bg()),
                                    Some((COLOR_BORDER, 0.45)),
                                );
                                push_rect(
                                    cur_items,
                                    RectPt {
                                        x: cx,
                                        y: cy,
                                        w: cc_w,
                                        h: 9.0,
                                    },
                                    Some(member.tone.header_band_bg()),
                                    None,
                                );
                                draw_text_fit(
                                    cur_items,
                                    &matcher,
                                    session,
                                    SemanticTag::Paragraph,
                                    TextRole::UiBold,
                                    &member.id,
                                    cx + 2.0,
                                    cy + 6.7,
                                    4.1,
                                    cc_w * 0.56,
                                    COLOR_INK,
                                );
                                if !member.tag.is_empty() {
                                    draw_text_right_fit(
                                        cur_items,
                                        &matcher,
                                        session,
                                        SemanticTag::Paragraph,
                                        TextRole::UiBold,
                                        &member.tag,
                                        cx + cc_w - 1.8,
                                        cy + 6.7,
                                        3.8,
                                        cc_w * 0.38,
                                        member.tone.badge_color(),
                                    );
                                }
                                let chip_href = member.href.clone().or_else(|| {
                                    (!member.id.is_empty()).then(|| format!("#{}", member.id))
                                });
                                draw_glyph_centered_in_box(
                                    cur_items,
                                    &matcher,
                                    session,
                                    &member.glyph,
                                    cx,
                                    cy + 9.0,
                                    cc_w,
                                    29.0,
                                    g_fs,
                                    COLOR_INK,
                                    chip_href.as_deref(),
                                );
                                draw_text_centered_fit(
                                    cur_items,
                                    &matcher,
                                    session,
                                    SemanticTag::Paragraph,
                                    TextRole::Mono,
                                    &member.codepoint,
                                    cx + cc_w * 0.5,
                                    cy + compact_chip_h - 3.8,
                                    4.0,
                                    cc_w - 3.5,
                                    COLOR_MUTED,
                                    None,
                                );
                            }
                        }

                        *cur_y += compact_row_h + compact_row_gap;
                        buf.clear();
                    };

                for group in groups {
                    let lanes = if *compact_columns {
                        if group.members.len() <= 3 {
                            3
                        } else if group.members.len() <= 5 {
                            2
                        } else {
                            1
                        }
                    } else {
                        1
                    };

                    if lanes > 1 {
                        if !compact_buf.is_empty()
                            && (compact_lanes != lanes
                                || group.outline_marker.is_some()
                                || compact_buf.len() >= compact_lanes)
                        {
                            flush_compact_row(
                                &mut pages,
                                &mut cur_items,
                                &mut cur_y,
                                &mut page_first_head,
                                &mut page_last_head,
                                &mut anchors,
                                &mut outlines,
                                &mut compact_buf,
                                compact_lanes,
                                &mut session,
                            );
                        }
                        compact_lanes = lanes;
                        compact_buf.push(group);
                        if compact_buf.len() >= compact_lanes {
                            flush_compact_row(
                                &mut pages,
                                &mut cur_items,
                                &mut cur_y,
                                &mut page_first_head,
                                &mut page_last_head,
                                &mut anchors,
                                &mut outlines,
                                &mut compact_buf,
                                compact_lanes,
                                &mut session,
                            );
                        }
                        continue;
                    }

                    if !compact_buf.is_empty() {
                        flush_compact_row(
                            &mut pages,
                            &mut cur_items,
                            &mut cur_y,
                            &mut page_first_head,
                            &mut page_last_head,
                            &mut anchors,
                            &mut outlines,
                            &mut compact_buf,
                            compact_lanes,
                            &mut session,
                        );
                    }

                    let min_needed = band_h + 4.0 + chip_h;
                    if cur_y + min_needed > body_top + body_h && !cur_items.is_empty() {
                        flush_page(
                            &mut pages,
                            &mut cur_items,
                            &mut page_first_head,
                            &mut page_last_head,
                            &mut session,
                        );
                        cur_y = body_top;
                    }
                    let group_anchor = format!("group-{}", group.head_codepoint);
                    anchors.entry(group_anchor.clone()).or_insert(AnchorTarget {
                        page_index: pages.len(),
                        display_page_number: pages.len() + 1,
                        y_pt: cur_y,
                    });
                    if let Some(ref label) = group.outline_marker {
                        outlines.push(OutlineEntry {
                            level: 2,
                            title: label.clone(),
                            page_index: pages.len(),
                            y_pt: cur_y,
                            html_id: Some(group_anchor),
                            open: None,
                        });
                    }
                    if page_first_head.is_empty() {
                        page_first_head = group.head_glyph.clone();
                    }
                    page_last_head = group.head_glyph.clone();
                    draw_band(&mut cur_items, cur_y, group, false, &mut session);
                    cur_y += band_h + 4.0;

                    for row_members in group.members.chunks(cpr) {
                        if cur_y + chip_h > body_top + body_h && !cur_items.is_empty() {
                            flush_page(
                                &mut pages,
                                &mut cur_items,
                                &mut page_first_head,
                                &mut page_last_head,
                                &mut session,
                            );
                            cur_y = body_top;
                            page_first_head = group.head_glyph.clone();
                            page_last_head = group.head_glyph.clone();
                            draw_band(&mut cur_items, cur_y, group, true, &mut session);
                            cur_y += band_h + 4.0;
                        }
                        for (c, member) in row_members.iter().enumerate() {
                            let cx = body_left + c as f32 * (chip_w + chip_gap);
                            let cy = cur_y;
                            push_rect(
                                &mut cur_items,
                                RectPt {
                                    x: cx,
                                    y: cy,
                                    w: chip_w,
                                    h: chip_h,
                                },
                                Some(member.tone.card_bg()),
                                Some((COLOR_BORDER, 0.45)),
                            );
                            push_rect(
                                &mut cur_items,
                                RectPt {
                                    x: cx,
                                    y: cy,
                                    w: chip_w,
                                    h: 9.5,
                                },
                                Some(member.tone.header_band_bg()),
                                None,
                            );
                            draw_text(
                                &mut cur_items,
                                &matcher,
                                &mut session,
                                SemanticTag::Paragraph,
                                TextRole::UiBold,
                                &member.id,
                                cx + 2.5,
                                cy + 7.1,
                                4.5,
                                COLOR_INK,
                            );
                            if !member.tag.is_empty() {
                                draw_text_right(
                                    &mut cur_items,
                                    &matcher,
                                    &mut session,
                                    SemanticTag::Paragraph,
                                    TextRole::UiBold,
                                    &member.tag,
                                    cx + chip_w - 2.3,
                                    cy + 7.1,
                                    4.2,
                                    member.tone.badge_color(),
                                );
                            }
                            let chip_href = member.href.clone().or_else(|| {
                                (!member.id.is_empty()).then(|| format!("#{}", member.id))
                            });
                            draw_glyph_centered_in_box(
                                &mut cur_items,
                                &matcher,
                                &mut session,
                                &member.glyph,
                                cx,
                                cy + 9.5,
                                chip_w,
                                30.0,
                                19.0,
                                COLOR_INK,
                                chip_href.as_deref(),
                            );
                            draw_text_centered_fit(
                                &mut cur_items,
                                &matcher,
                                &mut session,
                                SemanticTag::Paragraph,
                                TextRole::Mono,
                                &member.codepoint,
                                cx + chip_w * 0.5,
                                cy + chip_h - 4.2,
                                4.3,
                                chip_w - 4.0,
                                COLOR_MUTED,
                                None,
                            );
                        }
                        cur_y += chip_h + chip_gap;
                    }
                    cur_y += group_gap;
                }
                if !compact_buf.is_empty() {
                    flush_compact_row(
                        &mut pages,
                        &mut cur_items,
                        &mut cur_y,
                        &mut page_first_head,
                        &mut page_last_head,
                        &mut anchors,
                        &mut outlines,
                        &mut compact_buf,
                        compact_lanes,
                        &mut session,
                    );
                }
                flush_page(
                    &mut pages,
                    &mut cur_items,
                    &mut page_first_head,
                    &mut page_last_head,
                    &mut session,
                );
            }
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
