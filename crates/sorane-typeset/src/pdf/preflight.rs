// SPDX-License-Identifier: MIT OR Apache-2.0

//! Built-in commercial offset prepress preflight validator (ISO 15930-7 PDF/X-4 & GWG 2022).

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use serde::{Deserialize, Serialize};

use crate::{
    inline::{ColorRgba, PaintColor},
    layout::{DrawItem, FragmentTree, ImageFormat, ImpositionMode, RectPt, impose_fragment_tree},
    pdf::{
        ColorRenderContext, PdfOptions, PdfStandard, PrepressOptions, color_transform,
        is_white_paint, pdfx4,
    },
    style::{OverprintMode, ProcessingStep},
};

/// Conversion factor from millimeters to PDF points (`72 / 25.4`).
const MM_TO_PT: f32 = 72.0 / 25.4;

/// Severity of a prepress preflight diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightSeverity {
    /// Non-conforming or press-blocking defect (fails strict preflight).
    Error,
    /// Commercial print risk that should be reviewed before plate making.
    Warning,
    /// Informational production summary note.
    Info,
}

/// Single finding emitted by commercial prepress preflight inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightFinding {
    /// Stable machine-readable rule ID (e.g. `"PF-01"`, `"PF-02"`, `"X4-07"`).
    pub code: String,
    /// Diagnostic severity (`error`, `warning`, `info`).
    pub severity: PreflightSeverity,
    /// 1-based physical page number when page-scoped, or `None` for document-level findings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
    /// Human-readable description of the issue and recommended remediation.
    pub message: String,
}

/// Structured commercial offset prepress preflight report (ISO 15930-7 + GWG 2022).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreflightReport {
    /// Target PDF conformance standard label.
    pub standard: String,
    /// Total physical page count audited.
    pub page_count: usize,
    /// `true` when `error_count == 0`.
    pub passed: bool,
    /// Number of `PreflightSeverity::Error` findings.
    pub error_count: usize,
    /// Number of `PreflightSeverity::Warning` findings.
    pub warning_count: usize,
    /// Distinct custom spot/separation colorant names used in the document.
    pub spot_colorants: Vec<String>,
    /// Distinct ISO 19593-1 PDF Processing Steps layers present in the document (e.g. `"Structural/Cutting"`, `"Varnish"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processing_steps: Vec<String>,
    /// Maximum observed CMYK total ink coverage (TAC = C+M+Y+K in `%`, `0..=400`).
    pub max_tac_pct: u16,
    /// Lowest effective raster image DPI observed across all pages, if any raster image exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_image_dpi: Option<f32>,
    /// Number of native 4-channel CMYK raster images inspected across all pages.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cmyk_image_count: usize,
    /// Number of RGB raster images inspected across all pages.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rgb_image_count: usize,
    /// Ordered list of all findings.
    pub findings: Vec<PreflightFinding>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl PreflightReport {
    /// Preserve layout findings when color conversion or serialization fails.
    pub(crate) fn record_render_error(&mut self, error: &crate::TypesetError) {
        let message = error.to_string();
        if !self
            .findings
            .iter()
            .any(|f| f.severity == PreflightSeverity::Error && f.message == message)
        {
            self.findings.push(PreflightFinding {
                code: "PF-11".to_owned(),
                severity: PreflightSeverity::Error,
                page: None,
                message,
            });
            self.error_count += 1;
        }
        self.passed = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize(
        standard: PdfStandard,
        page_count: usize,
        spot_colorants: Vec<String>,
        processing_steps: Vec<String>,
        max_tac_pct: u16,
        min_image_dpi: Option<f32>,
        cmyk_image_count: usize,
        rgb_image_count: usize,
        findings: Vec<PreflightFinding>,
    ) -> Self {
        let error_count = findings
            .iter()
            .filter(|f| f.severity == PreflightSeverity::Error)
            .count();
        let warning_count = findings
            .iter()
            .filter(|f| f.severity == PreflightSeverity::Warning)
            .count();
        let std_name = match standard {
            PdfStandard::Default => "default",
            PdfStandard::PdfA2b => "pdf-a2b",
            PdfStandard::PdfA3b => "pdf-a3b",
            PdfStandard::PdfA4 => "pdf-a4",
            PdfStandard::PdfX4 => "pdf-x4",
            PdfStandard::PdfX6 => "pdf-x6",
            PdfStandard::PdfUa1 => "pdf-ua1",
            PdfStandard::PdfA2bUa1 => "pdf-a2b-ua1",
            PdfStandard::PdfA3bUa1 => "pdf-a3b-ua1",
        };
        Self {
            standard: std_name.to_owned(),
            page_count,
            passed: error_count == 0,
            error_count,
            warning_count,
            spot_colorants,
            processing_steps,
            max_tac_pct,
            min_image_dpi,
            cmyk_image_count,
            rgb_image_count,
            findings,
        }
    }
}

/// Color-space classification extracted from raster image headers without full decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RasterColorSpace {
    Gray,
    Rgb,
    Cmyk,
}

/// Lightweight metadata extracted from PNG, JPEG, or WebP headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RasterImageInfo {
    width: u32,
    height: u32,
    color_space: RasterColorSpace,
}

/// Extract pixel dimensions and color space from PNG, JPEG, or WebP headers without full decode.
fn raster_image_info(format: ImageFormat, data: &[u8]) -> Option<RasterImageInfo> {
    match format {
        ImageFormat::Png => {
            if data.len() >= 26 && &data[0..8] == b"\x89PNG\r\n\x1a\n" && &data[12..16] == b"IHDR" {
                let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
                let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
                let color_space = match data[25] {
                    0 | 4 => RasterColorSpace::Gray,
                    _ => RasterColorSpace::Rgb,
                };
                return (width > 0 && height > 0).then_some(RasterImageInfo {
                    width,
                    height,
                    color_space,
                });
            }
            None
        }
        ImageFormat::Jpeg => {
            if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
                return None;
            }
            let mut i = 2usize;
            while i + 3 < data.len() {
                while i < data.len() && data[i] != 0xFF {
                    i += 1;
                }
                while i < data.len() && data[i] == 0xFF {
                    i += 1;
                }
                if i >= data.len() {
                    break;
                }
                let marker = data[i];
                i += 1;
                if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
                    continue;
                }
                if i + 1 >= data.len() {
                    break;
                }
                let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                if seg_len < 2 || i + seg_len > data.len() {
                    break;
                }
                // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
                let is_sof = matches!(
                    marker,
                    0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
                );
                if is_sof && seg_len >= 8 && i + 8 <= data.len() {
                    let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
                    let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
                    let color_space = match data[i + 7] {
                        1 => RasterColorSpace::Gray,
                        4 => RasterColorSpace::Cmyk,
                        _ => RasterColorSpace::Rgb,
                    };
                    return (width > 0 && height > 0).then_some(RasterImageInfo {
                        width,
                        height,
                        color_space,
                    });
                }
                i += seg_len;
            }
            None
        }
        ImageFormat::Webp => {
            if data.len() < 30 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
                return None;
            }
            let dims = match &data[12..16] {
                b"VP8 " if data.len() >= 30 => {
                    let w = u32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3FFF);
                    let h = u32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3FFF);
                    (w > 0 && h > 0).then_some((w, h))
                }
                b"VP8L" if data.len() >= 25 => {
                    let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
                    let w = (bits & 0x3FFF) + 1;
                    let h = ((bits >> 14) & 0x3FFF) + 1;
                    Some((w, h))
                }
                b"VP8X" if data.len() >= 30 => {
                    let w = 1
                        + (u32::from(data[24])
                            | (u32::from(data[25]) << 8)
                            | (u32::from(data[26]) << 16));
                    let h = 1
                        + (u32::from(data[27])
                            | (u32::from(data[28]) << 8)
                            | (u32::from(data[29]) << 16));
                    Some((w, h))
                }
                _ => None,
            };
            dims.map(|(width, height)| RasterImageInfo {
                width,
                height,
                color_space: RasterColorSpace::Rgb,
            })
        }
    }
}

fn cmyk_tac_pct(c: u8, m: u8, y: u8, k: u8) -> u16 {
    let sum = f32::from(c) + f32::from(m) + f32::from(y) + f32::from(k);
    (sum / 255.0 * 100.0).round() as u16
}

fn check_bleed_touching(
    rect: RectPt,
    trim_w: f32,
    trim_h: f32,
    bleed: f32,
    page_num: usize,
    findings: &mut Vec<PreflightFinding>,
    warned_bleed_pages: &mut BTreeSet<usize>,
) {
    if bleed <= 0.01 || warned_bleed_pages.contains(&page_num) {
        return;
    }
    let eps = 0.5_f32;
    let edge_zone = 1.0 * MM_TO_PT;
    let x2 = rect.x + rect.w;
    let y2 = rect.y + rect.h;
    let short_left = rect.x <= edge_zone && rect.x > -bleed + eps && rect.x >= -eps;
    let short_top = rect.y <= edge_zone && rect.y > -bleed + eps && rect.y >= -eps;
    let short_right = x2 >= trim_w - edge_zone && x2 < trim_w + bleed - eps && x2 <= trim_w + eps;
    let short_bottom = y2 >= trim_h - edge_zone && y2 < trim_h + bleed - eps && y2 <= trim_h + eps;
    if short_left || short_top || short_right || short_bottom {
        warned_bleed_pages.insert(page_num);
        findings.push(PreflightFinding {
            code: "PF-07".to_owned(),
            severity: PreflightSeverity::Warning,
            page: Some(page_num),
            message: format!(
                "object touches trim edge without extending full bleed ({:.1} mm); risk of white sliver after trimming",
                bleed / MM_TO_PT
            ),
        });
    }
}

struct PreflightCollector<'a> {
    colors: ColorRenderContext<'a>,
    prepress: &'a PrepressOptions,
    findings: Vec<PreflightFinding>,
    spot_map: BTreeMap<String, (ColorRgba, Option<[u8; 4]>)>,
    spot_conflicts: BTreeSet<String>,
    processing_steps: BTreeSet<String>,
    max_tac_pct: u16,
    min_image_dpi: Option<f32>,
    cmyk_image_count: usize,
    rgb_image_count: usize,
    warned_rgb_pages: BTreeSet<usize>,
    warned_rgb_image_pages: BTreeSet<usize>,
    warned_hairline_pages: BTreeSet<usize>,
    warned_rich_black_pages: BTreeSet<usize>,
    warned_bleed_pages: BTreeSet<usize>,
    errored_white_op_pages: BTreeSet<usize>,
    warned_non_spot_steps: BTreeSet<(usize, String)>,
    errored_step_knockout: BTreeSet<(usize, String)>,
}

impl<'a> PreflightCollector<'a> {
    fn inspect_prepress_item(
        &mut self,
        mode: OverprintMode,
        step: Option<&ProcessingStep>,
        fill: Option<&PaintColor>,
        stroke: Option<&PaintColor>,
        page_num: usize,
    ) {
        let want_fill_explicit = matches!(mode, OverprintMode::Fill | OverprintMode::All);
        let want_stroke_explicit = matches!(mode, OverprintMode::Stroke | OverprintMode::All);
        let white_fill_op = want_fill_explicit && fill.is_some_and(is_white_paint);
        let white_stroke_op = want_stroke_explicit && stroke.is_some_and(is_white_paint);
        if (white_fill_op || white_stroke_op) && self.errored_white_op_pages.insert(page_num) {
            self.findings.push(PreflightFinding {
                code: "PF-08".to_owned(),
                severity: PreflightSeverity::Error,
                page: Some(page_num),
                message: "overprint requested on white object (CMYK 0/0/0/0 or RGB 255/255/255); suppressed in PDF output per GWG 2022 to prevent invisible artwork".to_owned(),
            });
        }

        if let Some(step) = step {
            let label = step.to_css_value();
            self.processing_steps.insert(label.clone());
            if step.requires_overprint_spot() {
                if mode == OverprintMode::None
                    && self.errored_step_knockout.insert((page_num, label.clone()))
                {
                    self.findings.push(PreflightFinding {
                        code: "PF-09".to_owned(),
                        severity: PreflightSeverity::Error,
                        page: Some(page_num),
                        message: format!(
                            "ISO 19593-1 processing step '{label}' explicitly disables overprint (-sorane-overprint: none), which would knock out underlying print content"
                        ),
                    });
                }
                let has_non_spot = fill.is_some_and(|c| !matches!(c, PaintColor::Spot { .. }))
                    || stroke.is_some_and(|c| !matches!(c, PaintColor::Spot { .. }));
                if has_non_spot && self.warned_non_spot_steps.insert((page_num, label.clone())) {
                    self.findings.push(PreflightFinding {
                        code: "PF-09".to_owned(),
                        severity: PreflightSeverity::Warning,
                        page: Some(page_num),
                        message: format!(
                            "ISO 19593-1 processing step '{label}' uses non-spot color; overlapping processing steps should use a dedicated Separation spot color"
                        ),
                    });
                }
            }
        }
    }

    fn inspect_inks(&mut self, [c, m, y, k]: [u8; 4], page_num: usize, is_small_text: bool) {
        let tac = cmyk_tac_pct(c, m, y, k);
        if tac > self.max_tac_pct {
            self.max_tac_pct = tac;
        }
        if tac > self.prepress.tac_error_pct {
            self.findings.push(PreflightFinding {
                code: "PF-02".to_owned(),
                severity: PreflightSeverity::Error,
                page: Some(page_num),
                message: format!(
                    "CMYK total ink coverage {tac}% exceeds error threshold {}%",
                    self.prepress.tac_error_pct
                ),
            });
        } else if tac > self.prepress.tac_warning_pct {
            self.findings.push(PreflightFinding {
                code: "PF-02".to_owned(),
                severity: PreflightSeverity::Warning,
                page: Some(page_num),
                message: format!(
                    "CMYK total ink coverage {tac}% exceeds warning threshold {}%",
                    self.prepress.tac_warning_pct
                ),
            });
        }
        if is_small_text && !self.warned_rich_black_pages.contains(&page_num) {
            let active_plates =
                usize::from(c > 0) + usize::from(m > 0) + usize::from(y > 0) + usize::from(k > 0);
            let is_rich_black =
                (k >= 128 && active_plates >= 2) || (active_plates >= 3 && tac >= 150);
            if is_rich_black {
                self.warned_rich_black_pages.insert(page_num);
                self.findings.push(PreflightFinding {
                            code: "PF-05".to_owned(),
                            severity: PreflightSeverity::Warning,
                            page: Some(page_num),
                            message: "small text (<= 12pt) uses multi-plate rich black; consider single-plate K (device-cmyk(0,0,0,1)) to avoid misregistration".to_owned(),
                        });
            }
        }
    }

    fn inspect_color(&mut self, c: &PaintColor, page_num: usize, is_small_text: bool) {
        match c {
            PaintColor::Cmyk { c, m, y, k, .. } => {
                self.inspect_inks([*c, *m, *y, *k], page_num, is_small_text)
            }
            PaintColor::Rgba(rgba) => {
                if rgba.a == 0 {
                    return;
                }
                if let Some(inks) = self.colors.process_inks(rgba) {
                    self.inspect_inks(inks, page_num, is_small_text);
                } else if self.colors.is_pdfx4 && self.warned_rgb_pages.insert(page_num) {
                    self.findings.push(PreflightFinding {
                        code: "PF-04".to_owned(),
                        severity: PreflightSeverity::Warning,
                        page: Some(page_num),
                        message: "page contains sRGB color objects; RIP will convert via ICCBased sRGB to CMYK OutputIntent".to_owned(),
                    });
                }
            }
            PaintColor::Spot {
                name,
                fallback,
                fallback_cmyk,
                ..
            } => {
                if let Some([c, m, y, k]) = fallback_cmyk {
                    let tac = cmyk_tac_pct(*c, *m, *y, *k);
                    if tac > self.max_tac_pct {
                        self.max_tac_pct = tac;
                    }
                }
                let key = (*fallback, *fallback_cmyk);
                if let Some(prev) = self.spot_map.get(name) {
                    if prev != &key && self.spot_conflicts.insert(name.clone()) {
                        self.findings.push(PreflightFinding {
                            code: "PF-06".to_owned(),
                            severity: PreflightSeverity::Error,
                            page: Some(page_num),
                            message: format!(
                                "inconsistent alternate/fallback color definitions for spot colorant {name:?} (violates ISO 15930-7 §6.2.4.4)"
                            ),
                        });
                    }
                } else {
                    self.spot_map.insert(name.clone(), key);
                }
            }
        }
    }

    fn warn_hairline(&mut self, width_pt: f32, page_num: usize, kind: &str) {
        if width_pt < 0.25 && self.warned_hairline_pages.insert(page_num) {
            self.findings.push(PreflightFinding {
                code: "PF-03".to_owned(),
                severity: PreflightSeverity::Warning,
                page: Some(page_num),
                message: format!(
                    "hairline {kind} width ({width_pt:.2} pt < 0.25 pt) may fail to hold on offset plates"
                ),
            });
        }
    }
}

/// Inspect a paginated [`FragmentTree`] against GWG 2022 commercial sheetfed offset rules
/// (`PF-01`..`PF-09`) and ISO 19593-1 processing-step interaction rules.
///
/// When [`PrepressOptions::imposition`] is active, applies imposition before inspection so page
/// counts and bleed geometry match the rendered press sheets.
pub fn preflight_fragment_tree(
    tree: &FragmentTree,
    options: &PdfOptions,
    prepress: &PrepressOptions,
) -> PreflightReport {
    let effective: Cow<'_, FragmentTree> = match prepress.imposition {
        Some(ref imp) if imp.mode != ImpositionMode::None => {
            Cow::Owned(impose_fragment_tree(tree, imp))
        }
        _ => Cow::Borrowed(tree),
    };
    let transform = color_transform(options, prepress);
    let colors = ColorRenderContext::new(
        options,
        prepress,
        transform.as_ref().ok().and_then(Option::as_ref),
    );
    let mut report = preflight_fragment_tree_raw(effective.as_ref(), options, prepress, colors);
    if let Err(error) = transform {
        report.record_render_error(&error);
    }
    report
}

/// Inspect an already-imposed (or single-page) [`FragmentTree`] without re-applying imposition.
pub(super) fn preflight_fragment_tree_raw(
    tree: &FragmentTree,
    options: &PdfOptions,
    prepress: &PrepressOptions,
    colors: ColorRenderContext<'_>,
) -> PreflightReport {
    let is_pdfx4 = options.standard.is_pdfx4();
    let mut state = PreflightCollector {
        colors,
        prepress,
        findings: Vec::new(),
        spot_map: BTreeMap::new(),
        spot_conflicts: BTreeSet::new(),
        processing_steps: BTreeSet::new(),
        max_tac_pct: 0,
        min_image_dpi: None,
        cmyk_image_count: 0,
        rgb_image_count: 0,
        warned_rgb_pages: BTreeSet::new(),
        warned_rgb_image_pages: BTreeSet::new(),
        warned_hairline_pages: BTreeSet::new(),
        warned_rich_black_pages: BTreeSet::new(),
        warned_bleed_pages: BTreeSet::new(),
        errored_white_op_pages: BTreeSet::new(),
        warned_non_spot_steps: BTreeSet::new(),
        errored_step_knockout: BTreeSet::new(),
    };

    if is_pdfx4 {
        match options.cmyk_profile.as_deref() {
            None => state.findings.push(PreflightFinding {
                code: "X4-11".to_owned(),
                severity: PreflightSeverity::Error,
                page: None,
                message: "PdfStandard::PdfX4/PdfX6 requires a 4-channel CMYK 'prtr' ICC profile in PdfOptions::cmyk_profile".to_owned(),
            }),
            Some(icc) => {
                if let Err(err) = pdfx4::validate_cmyk_output_profile_for_pdfx(icc, options.standard.is_pdfx6()) {
                    state.findings.push(PreflightFinding {
                        code: "X4-11".to_owned(),
                        severity: PreflightSeverity::Error,
                        page: None,
                        message: err.to_string(),
                    });
                }
            }
        }
    }

    if is_pdfx4 && prepress.debug_overlay {
        state.findings.push(PreflightFinding {
            code: "PF-10".to_owned(),
            severity: PreflightSeverity::Warning,
            page: None,
            message: "PrepressOptions::debug_overlay is enabled; disable debug layout guides before sending final PDF/X-4 to press".to_owned(),
        });
    }

    for page in &tree.pages {
        let page_num = page.page_number;
        let trim_w = page.size.width_pt;
        let trim_h = page.size.height_pt;
        let bleed = page.bleed_pt.max(0.0);
        let mut prepress_stack: Vec<(OverprintMode, Option<ProcessingStep>)> = Vec::new();

        for tagged in &page.items {
            match &tagged.item {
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
            let (active_overprint, active_step) = prepress_stack
                .last()
                .map(|(op, st)| (*op, st.as_ref()))
                .unwrap_or((OverprintMode::Auto, None));

            match &tagged.item {
                DrawItem::Rect { rect, fill, stroke } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        fill.as_ref(),
                        stroke.as_ref().map(|(c, _)| c),
                        page_num,
                    );
                    if let Some(f) = fill {
                        state.inspect_color(f, page_num, false);
                        let min_dim = rect.w.min(rect.h);
                        let max_dim = rect.w.max(rect.h);
                        if min_dim > 0.0 && min_dim < 0.25 && max_dim >= 1.0 {
                            state.warn_hairline(min_dim, page_num, "border/rule");
                        }
                        check_bleed_touching(
                            *rect,
                            trim_w,
                            trim_h,
                            bleed,
                            page_num,
                            &mut state.findings,
                            &mut state.warned_bleed_pages,
                        );
                    }
                    if let Some((sc, w)) = stroke {
                        state.inspect_color(sc, page_num, false);
                        state.warn_hairline(*w, page_num, "stroke");
                    }
                }
                DrawItem::RoundedRect {
                    rect, fill, stroke, ..
                } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        fill.as_ref(),
                        stroke.as_ref().map(|(c, _)| c),
                        page_num,
                    );
                    if let Some(f) = fill {
                        state.inspect_color(f, page_num, false);
                        check_bleed_touching(
                            *rect,
                            trim_w,
                            trim_h,
                            bleed,
                            page_num,
                            &mut state.findings,
                            &mut state.warned_bleed_pages,
                        );
                    }
                    if let Some((sc, w)) = stroke {
                        state.inspect_color(sc, page_num, false);
                        state.warn_hairline(*w, page_num, "stroke");
                    }
                }
                DrawItem::Line {
                    color, width_pt, ..
                } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        None,
                        Some(color),
                        page_num,
                    );
                    state.inspect_color(color, page_num, false);
                    state.warn_hairline(*width_pt, page_num, "rule");
                }
                DrawItem::Path { fill, stroke, .. } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        fill.as_ref(),
                        stroke.as_ref().map(|(c, _)| c),
                        page_num,
                    );
                    if let Some(f) = fill {
                        state.inspect_color(f, page_num, false);
                    }
                    if let Some((sc, w)) = stroke {
                        state.inspect_color(sc, page_num, false);
                        state.warn_hairline(*w, page_num, "path");
                    }
                }
                DrawItem::TextRun {
                    color,
                    font_size_pt,
                    ..
                } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        Some(color),
                        None,
                        page_num,
                    );
                    state.inspect_color(color, page_num, *font_size_pt <= 12.0);
                }
                DrawItem::RasterImage { rect, data, format } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        None,
                        None,
                        page_num,
                    );
                    check_bleed_touching(
                        *rect,
                        trim_w,
                        trim_h,
                        bleed,
                        page_num,
                        &mut state.findings,
                        &mut state.warned_bleed_pages,
                    );
                    if let Some(info) = raster_image_info(*format, data) {
                        let px_w = info.width;
                        let px_h = info.height;
                        match info.color_space {
                            RasterColorSpace::Cmyk => {
                                state.cmyk_image_count += 1;
                            }
                            RasterColorSpace::Gray => {}
                            RasterColorSpace::Rgb => {
                                let auto_separated =
                                    prepress.convert_rgb_to_cmyk && *format != ImageFormat::Jpeg;
                                if auto_separated {
                                    state.cmyk_image_count += 1;
                                } else {
                                    state.rgb_image_count += 1;
                                    if is_pdfx4 && state.warned_rgb_image_pages.insert(page_num) {
                                        state.findings.push(PreflightFinding {
                                            code: "PF-04".to_owned(),
                                            severity: PreflightSeverity::Warning,
                                            page: Some(page_num),
                                            message: format!(
                                                "page contains RGB raster image ({px_w}x{px_h}px); RIP will convert sRGB to CMYK OutputIntent (consider native CMYK JPEG for press-critical photography)"
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                        if rect.w > 0.0 && rect.h > 0.0 {
                            let dpi_x = (px_w as f32) / (rect.w / 72.0);
                            let dpi_y = (px_h as f32) / (rect.h / 72.0);
                            let eff_dpi = dpi_x.min(dpi_y);
                            state.min_image_dpi = Some(match state.min_image_dpi {
                                Some(cur) => cur.min(eff_dpi),
                                None => eff_dpi,
                            });
                            if eff_dpi < prepress.error_image_dpi {
                                state.findings.push(PreflightFinding {
                                    code: "PF-01".to_owned(),
                                    severity: PreflightSeverity::Error,
                                    page: Some(page_num),
                                    message: format!(
                                        "raster image ({px_w}x{px_h}px) effective resolution {eff_dpi:.1} dpi is below error threshold {:.0} dpi",
                                        prepress.error_image_dpi
                                    ),
                                });
                            } else if eff_dpi < prepress.min_image_dpi {
                                state.findings.push(PreflightFinding {
                                    code: "PF-01".to_owned(),
                                    severity: PreflightSeverity::Warning,
                                    page: Some(page_num),
                                    message: format!(
                                        "raster image ({px_w}x{px_h}px) effective resolution {eff_dpi:.1} dpi is below recommended {:.0} dpi",
                                        prepress.min_image_dpi
                                    ),
                                });
                            }
                        }
                    }
                }
                DrawItem::Svg { rect, .. } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        None,
                        None,
                        page_num,
                    );
                    check_bleed_touching(
                        *rect,
                        trim_w,
                        trim_h,
                        bleed,
                        page_num,
                        &mut state.findings,
                        &mut state.warned_bleed_pages,
                    );
                }
                DrawItem::LinearGradient { rect, stops, .. }
                | DrawItem::RadialGradient { rect, stops, .. } => {
                    state.inspect_prepress_item(
                        active_overprint,
                        active_step,
                        None,
                        None,
                        page_num,
                    );
                    check_bleed_touching(
                        *rect,
                        trim_w,
                        trim_h,
                        bleed,
                        page_num,
                        &mut state.findings,
                        &mut state.warned_bleed_pages,
                    );
                    let all_cmyk = stops.iter().all(|s| match s.effective_paint() {
                        PaintColor::Cmyk { .. } => true,
                        PaintColor::Rgba(rgba) => {
                            prepress.convert_neutral_black_to_k
                                && rgba.r == rgba.g
                                && rgba.g == rgba.b
                        }
                        PaintColor::Spot {
                            fallback_cmyk: Some(_),
                            ..
                        } => true,
                        _ => false,
                    });
                    for stop in stops {
                        let paint = stop.effective_paint();
                        state.inspect_color(&paint, page_num, false);
                    }
                    if is_pdfx4
                        && !prepress.convert_rgb_to_cmyk
                        && !stops.is_empty()
                        && !all_cmyk
                        && !state.warned_rgb_pages.contains(&page_num)
                    {
                        state.warned_rgb_pages.insert(page_num);
                        state.findings.push(PreflightFinding {
                            code: "PF-04".to_owned(),
                            severity: PreflightSeverity::Warning,
                            page: Some(page_num),
                            message: "gradient uses sRGB stops; RIP will convert via ICCBased sRGB to CMYK OutputIntent".to_owned(),
                        });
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
    }

    let spot_colorants: Vec<String> = state.spot_map.into_keys().collect();
    let processing_steps: Vec<String> = state.processing_steps.into_iter().collect();
    PreflightReport::finalize(
        options.standard,
        tree.pages.len(),
        spot_colorants,
        processing_steps,
        state.max_tac_pct,
        state.min_image_dpi,
        state.cmyk_image_count,
        state.rgb_image_count,
        state.findings,
    )
}

fn parse_pdf_box_4(raw: &[u8]) -> Option<[f64; 4]> {
    let open = raw.iter().position(|&b| b == b'[')?;
    let close = raw[open..].iter().position(|&b| b == b']')?;
    let inner = std::str::from_utf8(&raw[open + 1..open + close]).ok()?;
    let nums: Vec<f64> = inner
        .split_ascii_whitespace()
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    if nums.len() == 4 && nums.iter().all(|v| v.is_finite()) {
        Some([nums[0], nums[1], nums[2], nums[3]])
    } else {
        None
    }
}

fn box_contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    const EPS: f64 = 0.05;
    let ox0 = outer[0].min(outer[2]);
    let oy0 = outer[1].min(outer[3]);
    let ox1 = outer[0].max(outer[2]);
    let oy1 = outer[1].max(outer[3]);
    let ix0 = inner[0].min(inner[2]);
    let iy0 = inner[1].min(inner[3]);
    let ix1 = inner[0].max(inner[2]);
    let iy1 = inner[1].max(inner[3]);
    ix0 + EPS >= ox0 && iy0 + EPS >= oy0 && ix1 <= ox1 + EPS && iy1 <= oy1 + EPS
}

/// Structurally audit serialized PDF bytes against ISO 15930-7 (PDF/X-4:2010) requirements
/// (`X4-01`..`X4-23`).
pub fn audit_pdfx4_bytes(pdf: &[u8]) -> Vec<PreflightFinding> {
    audit_pdfx_bytes_inner(pdf, false)
}

/// Structurally audit serialized PDF bytes against ISO 15930-9 (PDF/X-6:2020 / PDF 2.0)
/// requirements (`%PDF-2.0`, CMYK `prtr` ICC `OutputIntent`, `PDF/X-6` XMP & `/Info`).
pub fn audit_pdfx6_bytes(pdf: &[u8]) -> Vec<PreflightFinding> {
    audit_pdfx_bytes_inner(pdf, true)
}

fn audit_pdfx_bytes_inner(pdf: &[u8], is_pdfx6: bool) -> Vec<PreflightFinding> {
    let mut findings = Vec::new();
    let push_err =
        |findings: &mut Vec<PreflightFinding>, code: &str, page: Option<usize>, msg: String| {
            findings.push(PreflightFinding {
                code: code.to_owned(),
                severity: PreflightSeverity::Error,
                page,
                message: msg,
            });
        };

    let expected_hdr: &[u8] = if is_pdfx6 { b"%PDF-2.0" } else { b"%PDF-1.6" };
    if !pdf.starts_with(expected_hdr) {
        push_err(
            &mut findings,
            "X4-01",
            None,
            if is_pdfx6 {
                "PDF/X-6:2020 requires %PDF-2.0 header".to_owned()
            } else {
                "PDF/X-4:2010 requires %PDF-1.6 header".to_owned()
            },
        );
    }

    let Some(startxref_pos) = pdfx4::find_bytes_rpos(pdf, b"startxref") else {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "missing startxref marker".to_owned(),
        );
        return findings;
    };
    let Some(xref_off) = pdfx4::parse_pdf_usize_after(&pdf[startxref_pos..], b"startxref") else {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "malformed startxref offset".to_owned(),
        );
        return findings;
    };
    let Some(trailer_pos) = pdfx4::find_bytes_rpos(&pdf[..startxref_pos], b"trailer") else {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "missing trailer dictionary".to_owned(),
        );
        return findings;
    };
    let Some(trailer_dict) = pdfx4::extract_balanced_dict(pdf, trailer_pos) else {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "malformed trailer dictionary".to_owned(),
        );
        return findings;
    };

    if pdfx4::dict_has_top_level_key(trailer_dict, b"/Encrypt").is_some() {
        push_err(
            &mut findings,
            "X4-02",
            None,
            "PDF/X-4 forbids encryption (/Encrypt in trailer)".to_owned(),
        );
    }
    if pdfx4::dict_has_top_level_key(trailer_dict, b"/ID").is_none() {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "PDF/X-4 requires trailer /ID array".to_owned(),
        );
    }

    let offsets = pdfx4::parse_xref_table_offsets(pdf, xref_off);
    if offsets.is_empty() {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "failed to parse xref table offsets".to_owned(),
        );
        return findings;
    }

    // Catalog checks.
    if let Some(root_obj) = pdfx4::parse_pdf_usize_after(trailer_dict, b"/Root") {
        if let Some(cat) = pdfx4::find_indirect_obj_dict(pdf, &offsets, root_obj) {
            if pdfx4::dict_has_top_level_key(cat, b"/AF").is_some()
                || pdfx4::dict_has_top_level_key(cat, b"/EmbeddedFiles").is_some()
            {
                push_err(
                    &mut findings,
                    "X4-04",
                    None,
                    "PDF/X-4 forbids embedded files (/EmbeddedFiles / /AF)".to_owned(),
                );
            }
            if let Some(names_val) = pdfx4::dict_has_top_level_key(cat, b"/Names")
                && let Some(names_obj) = pdfx4::parse_pdf_usize_after(&names_val, b"")
                && let Some(names_dict) = pdfx4::find_indirect_obj_dict(pdf, &offsets, names_obj)
                && pdfx4::dict_has_top_level_key(names_dict, b"/EmbeddedFiles").is_some()
            {
                push_err(
                    &mut findings,
                    "X4-04",
                    None,
                    "PDF/X-4 forbids /Names /EmbeddedFiles".to_owned(),
                );
            }
            if pdfx4::dict_has_top_level_key(cat, b"/OpenAction").is_some() {
                push_err(
                    &mut findings,
                    "X4-05",
                    None,
                    "PDF/X-4 forbids /OpenAction in /Catalog".to_owned(),
                );
            }

            // OutputIntents
            match pdfx4::dict_has_top_level_key(cat, b"/OutputIntents") {
                None => push_err(
                    &mut findings,
                    "X4-10",
                    None,
                    "missing /OutputIntents in /Catalog".to_owned(),
                ),
                Some(oi_arr) => {
                    if let Some(oi_obj) = pdfx4::parse_pdf_usize_after(&oi_arr, b"[")
                        && let Some(oi_dict) = pdfx4::find_indirect_obj_dict(pdf, &offsets, oi_obj)
                    {
                        if pdfx4::dict_has_top_level_key(oi_dict, b"/S").as_deref()
                            != Some(b"/GTS_PDFX")
                        {
                            push_err(
                                &mut findings,
                                "X4-10",
                                None,
                                "OutputIntent missing /S /GTS_PDFX".to_owned(),
                            );
                        }
                        if pdfx4::dict_has_top_level_key(oi_dict, b"/OutputConditionIdentifier")
                            .is_none()
                        {
                            push_err(
                                &mut findings,
                                "X4-11",
                                None,
                                "OutputIntent missing /OutputConditionIdentifier".to_owned(),
                            );
                        }
                        match pdfx4::dict_has_top_level_key(oi_dict, b"/DestOutputProfile")
                            .and_then(|v| pdfx4::parse_pdf_usize_after(&v, b""))
                        {
                            None => push_err(
                                &mut findings,
                                "X4-11",
                                None,
                                "OutputIntent missing /DestOutputProfile reference".to_owned(),
                            ),
                            Some(icc_obj) => {
                                if let Some(icc_dict) =
                                    pdfx4::find_indirect_obj_dict(pdf, &offsets, icc_obj)
                                {
                                    if pdfx4::dict_has_top_level_key(icc_dict, b"/N").as_deref()
                                        != Some(b"4")
                                    {
                                        push_err(
                                            &mut findings,
                                            "X4-11",
                                            None,
                                            "/DestOutputProfile must declare /N 4 (CMYK)"
                                                .to_owned(),
                                        );
                                    }
                                } else {
                                    push_err(
                                        &mut findings,
                                        "X4-11",
                                        None,
                                        "dangling /DestOutputProfile object reference".to_owned(),
                                    );
                                }
                            }
                        }
                    } else {
                        push_err(
                            &mut findings,
                            "X4-10",
                            None,
                            "malformed /OutputIntents entry".to_owned(),
                        );
                    }
                }
            }

            // XMP Metadata
            match pdfx4::dict_has_top_level_key(cat, b"/Metadata")
                .and_then(|v| pdfx4::parse_pdf_usize_after(&v, b""))
            {
                None => push_err(
                    &mut findings,
                    "X4-20",
                    None,
                    "missing /Metadata stream in /Catalog".to_owned(),
                ),
                Some(meta_obj) => {
                    if let Some(meta_slice) =
                        pdfx4::read_indirect_obj_slice(pdf, &offsets, meta_obj)
                    {
                        if let Some(meta_dict) = pdfx4::extract_balanced_dict(meta_slice, 0)
                            && pdfx4::dict_has_top_level_key(meta_dict, b"/Filter").is_some()
                        {
                            push_err(
                                &mut findings,
                                "X4-20",
                                None,
                                "XMP /Metadata stream must be uncompressed in PDF/X-4".to_owned(),
                            );
                        }
                        let xmp = String::from_utf8_lossy(meta_slice);
                        let expected_xmp_ver = if is_pdfx6 {
                            "<pdfxid:GTS_PDFXVersion>PDF/X-6</pdfxid:GTS_PDFXVersion>"
                        } else {
                            "<pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>"
                        };
                        for required in [
                            expected_xmp_ver,
                            "<pdf:Trapped>",
                            "<xmp:CreateDate>",
                            "<xmp:ModifyDate>",
                            "<xmp:MetadataDate>",
                            "<dc:title>",
                            "<xmpMM:DocumentID>uuid:",
                            "<xmpMM:InstanceID>uuid:",
                            "<xmpMM:VersionID>",
                            "<xmpMM:RenditionClass>default</xmpMM:RenditionClass>",
                        ] {
                            if !xmp.contains(required) {
                                push_err(
                                    &mut findings,
                                    "X4-21",
                                    None,
                                    format!("XMP metadata missing required element {required}"),
                                );
                            }
                        }
                    }
                }
            }
        }
    } else {
        push_err(
            &mut findings,
            "X4-03",
            None,
            "missing /Root in trailer".to_owned(),
        );
    }

    // Info dictionary checks.
    if let Some(info_obj) = pdfx4::parse_pdf_usize_after(trailer_dict, b"/Info")
        && let Some(info_dict) = pdfx4::find_indirect_obj_dict(pdf, &offsets, info_obj)
    {
        let expected_info_ver: &[u8] = if is_pdfx6 { b"(PDF/X-6)" } else { b"(PDF/X-4)" };
        if pdfx4::dict_has_top_level_key(info_dict, b"/GTS_PDFXVersion").as_deref()
            != Some(expected_info_ver)
        {
            push_err(
                &mut findings,
                "X4-22",
                None,
                format!(
                    "/Info missing /GTS_PDFXVersion {}",
                    String::from_utf8_lossy(expected_info_ver)
                ),
            );
        }
        let trapped = pdfx4::dict_has_top_level_key(info_dict, b"/Trapped");
        if !matches!(trapped.as_deref(), Some(b"/False") | Some(b"/True")) {
            push_err(
                &mut findings,
                "X4-22",
                None,
                "/Info /Trapped must be /False or /True".to_owned(),
            );
        }
        if pdfx4::dict_has_top_level_key(info_dict, b"/ModDate").is_none() {
            push_err(
                &mut findings,
                "X4-22",
                None,
                "/Info missing /ModDate".to_owned(),
            );
        }
        if pdfx4::dict_has_top_level_key(info_dict, b"/Title").is_none() {
            push_err(
                &mut findings,
                "X4-22",
                None,
                "/Info missing /Title".to_owned(),
            );
        }
    } else {
        push_err(
            &mut findings,
            "X4-22",
            None,
            "missing /Info dictionary in trailer".to_owned(),
        );
    }

    // Object-level scans across all active xref entries.
    let mut page_seq = 0usize;
    for &obj_num in offsets.keys() {
        let Some(slice) = pdfx4::read_indirect_obj_slice(pdf, &offsets, obj_num) else {
            continue;
        };
        let Some(dict) = pdfx4::extract_balanced_dict(slice, 0) else {
            continue;
        };
        if pdfx4::dict_has_top_level_key(dict, b"/Filter")
            .is_some_and(|v| v.windows(10).any(|w| w == b"/LZWDecode"))
        {
            push_err(
                &mut findings,
                "X4-06",
                None,
                format!("object {obj_num} uses forbidden /LZWDecode filter"),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/OPI").is_some() {
            push_err(
                &mut findings,
                "X4-18",
                None,
                format!("object {obj_num} contains forbidden /OPI external reference"),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/JavaScript").is_some()
            || pdfx4::dict_has_top_level_key(dict, b"/JS").is_some()
        {
            push_err(
                &mut findings,
                "X4-05",
                None,
                format!("object {obj_num} contains forbidden JavaScript"),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/Subtype").as_deref() == Some(b"/Link") {
            push_err(
                &mut findings,
                "X4-19",
                None,
                format!(
                    "object {obj_num} is a /Link annotation forbidden inside printable area in PDF/X-4"
                ),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/ColorSpace").as_deref() == Some(b"/DeviceRGB") {
            push_err(
                &mut findings,
                "X4-12",
                None,
                format!("object {obj_num} uses uncalibrated /DeviceRGB under CMYK OutputIntent"),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/Type").as_deref() == Some(b"/OCG") {
            if pdfx4::dict_has_top_level_key(dict, b"/Name").is_none() {
                push_err(
                    &mut findings,
                    "X4-24",
                    None,
                    format!(
                        "OCG object {obj_num} missing required /Name entry (ISO 15930-7 §6.16)"
                    ),
                );
            }
            if let Some(gts_raw) = pdfx4::dict_has_top_level_key(dict, b"/GTS_Metadata")
                && let Some(gts_dict) = pdfx4::extract_balanced_dict(&gts_raw, 0)
                && pdfx4::dict_has_top_level_key(gts_dict, b"/GTS_ProcStepsGroup").is_none()
            {
                push_err(
                    &mut findings,
                    "X4-24",
                    None,
                    format!(
                        "OCG object {obj_num} /GTS_Metadata missing /GTS_ProcStepsGroup (ISO 19593-1 §6.2)"
                    ),
                );
            }
        }
        if pdfx4::dict_has_top_level_key(dict, b"/Type").as_deref() == Some(b"/ExtGState")
            && let Some(opm_raw) = pdfx4::dict_has_top_level_key(dict, b"/OPM")
            && opm_raw.as_slice() != b"0"
            && opm_raw.as_slice() != b"1"
        {
            push_err(
                &mut findings,
                "X4-25",
                None,
                format!(
                    "ExtGState object {obj_num} has invalid overprint mode /OPM {:?}",
                    String::from_utf8_lossy(&opm_raw)
                ),
            );
        }
        if pdfx4::dict_has_top_level_key(dict, b"/Type").as_deref() == Some(b"/Catalog")
            && let Some(ocp_raw) = pdfx4::dict_has_top_level_key(dict, b"/OCProperties")
            && let Some(ocp_dict) = pdfx4::extract_balanced_dict(&ocp_raw, 0)
        {
            if pdfx4::dict_has_top_level_key(ocp_dict, b"/OCGs").is_none() {
                push_err(
                    &mut findings,
                    "X4-24",
                    None,
                    "/Catalog /OCProperties missing required /OCGs array".to_owned(),
                );
            }
            match pdfx4::dict_has_top_level_key(ocp_dict, b"/D")
                .and_then(|d| pdfx4::extract_balanced_dict(&d, 0).map(|s| s.to_vec()))
            {
                None => push_err(
                    &mut findings,
                    "X4-24",
                    None,
                    "/Catalog /OCProperties missing required default configuration /D".to_owned(),
                ),
                Some(d_dict) => {
                    if pdfx4::dict_has_top_level_key(&d_dict, b"/Order").is_none() {
                        push_err(
                            &mut findings,
                            "X4-24",
                            None,
                            "/Catalog /OCProperties /D missing /Order array".to_owned(),
                        );
                    }
                    if let Some(bs) = pdfx4::dict_has_top_level_key(&d_dict, b"/BaseState")
                        && bs.as_slice() != b"/ON"
                    {
                        push_err(
                            &mut findings,
                            "X4-24",
                            None,
                            format!(
                                "/Catalog /OCProperties /D /BaseState must be /ON in PDF/X-4 (got {:?})",
                                String::from_utf8_lossy(&bs)
                            ),
                        );
                    }
                }
            }
        }
        if pdfx4::dict_has_top_level_key(dict, b"/Type").as_deref() == Some(b"/Page") {
            page_seq += 1;
            let trim_raw = pdfx4::dict_has_top_level_key(dict, b"/TrimBox");
            let art_raw = pdfx4::dict_has_top_level_key(dict, b"/ArtBox");
            let bleed_raw = pdfx4::dict_has_top_level_key(dict, b"/BleedBox");
            let media_raw = pdfx4::dict_has_top_level_key(dict, b"/MediaBox");

            if trim_raw.is_none() {
                push_err(
                    &mut findings,
                    "X4-07",
                    Some(page_seq),
                    format!("page object {obj_num} missing /TrimBox"),
                );
            }
            if art_raw.is_some() {
                push_err(
                    &mut findings,
                    "X4-07",
                    Some(page_seq),
                    format!(
                        "page object {obj_num} has both /TrimBox and /ArtBox (forbidden by ISO 15930-7)"
                    ),
                );
            }
            if let (Some(m), Some(t)) = (
                media_raw.as_deref().and_then(parse_pdf_box_4),
                trim_raw.as_deref().and_then(parse_pdf_box_4),
            ) {
                if (t[2] - t[0]).abs() <= 0.0 || (t[3] - t[1]).abs() <= 0.0 {
                    push_err(
                        &mut findings,
                        "X4-09",
                        Some(page_seq),
                        format!("page object {obj_num} has non-positive /TrimBox dimensions"),
                    );
                }
                if !box_contains(m, t) {
                    push_err(
                        &mut findings,
                        "X4-08",
                        Some(page_seq),
                        format!("page object {obj_num} violates TrimBox <= MediaBox"),
                    );
                }
                if let Some(b) = bleed_raw.as_deref().and_then(parse_pdf_box_4) {
                    if !box_contains(b, t) {
                        push_err(
                            &mut findings,
                            "X4-08",
                            Some(page_seq),
                            format!("page object {obj_num} violates TrimBox <= BleedBox"),
                        );
                    }
                    if !box_contains(m, b) {
                        push_err(
                            &mut findings,
                            "X4-08",
                            Some(page_seq),
                            format!("page object {obj_num} violates BleedBox <= MediaBox"),
                        );
                    }
                }
            }
            match pdfx4::dict_has_top_level_key(dict, b"/Group") {
                None => push_err(
                    &mut findings,
                    "X4-23",
                    Some(page_seq),
                    format!("page object {obj_num} missing CMYK transparency /Group"),
                ),
                Some(group_val) => {
                    if !group_val.windows(11).any(|w| w == b"/DeviceCMYK") {
                        push_err(
                            &mut findings,
                            "X4-23",
                            Some(page_seq),
                            format!("page object {obj_num} transparency /Group is not /DeviceCMYK"),
                        );
                    }
                }
            }
        }
    }

    if page_seq == 0 {
        push_err(
            &mut findings,
            "X4-07",
            None,
            "no /Type /Page objects found".to_owned(),
        );
    }

    findings
}

/// Run combined GWG 2022 layout preflight and ISO 15930-7 PDF/X-4 structural audit.
pub fn preflight_pdf(
    tree: &FragmentTree,
    pdf: &[u8],
    options: &PdfOptions,
    prepress: &PrepressOptions,
) -> PreflightReport {
    let mut report = preflight_fragment_tree(tree, options, prepress);
    if options.standard.is_pdfx4() {
        let mut x4_findings = if options.standard.is_pdfx6() {
            audit_pdfx6_bytes(pdf)
        } else {
            audit_pdfx4_bytes(pdf)
        };
        report.findings.append(&mut x4_findings);
        report.error_count = report
            .findings
            .iter()
            .filter(|f| f.severity == PreflightSeverity::Error)
            .count();
        report.warning_count = report
            .findings
            .iter()
            .filter(|f| f.severity == PreflightSeverity::Warning)
            .count();
        report.passed = report.error_count == 0;
    }
    report
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render a [`PreflightReport`] as a deterministic, self-contained HTML press-readiness certificate
/// suitable for archival or submission alongside offset print PDFs.
pub fn preflight_report_to_html(report: &PreflightReport) -> String {
    use std::fmt::Write as _;

    let status_label = if report.passed { "PASS" } else { "FAIL" };
    let status_bg = if report.passed { "#137333" } else { "#b3261e" };
    let min_dpi_str = report
        .min_image_dpi
        .map(|d| format!("{d:.1} DPI"))
        .unwrap_or_else(|| "N/A".to_owned());
    let spots_str = if report.spot_colorants.is_empty() {
        "None".to_owned()
    } else {
        report
            .spot_colorants
            .iter()
            .map(|s| escape_html(s))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let steps_str = if report.processing_steps.is_empty() {
        "None".to_owned()
    } else {
        report
            .processing_steps
            .iter()
            .map(|s| escape_html(s))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut html = String::with_capacity(4096);
    let _ = writeln!(
        html,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Sorane Prepress Preflight Certificate ({status_label})</title>\n<style>\nbody {{ font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif; color: #1f2328; margin: 24px auto; max-width: 920px; line-height: 1.5; }}\nheader {{ display: flex; justify-content: space-between; align-items: center; border-bottom: 2px solid #d0d7de; padding-bottom: 12px; margin-bottom: 18px; }}\n.badge {{ display: inline-block; padding: 4px 12px; border-radius: 999px; color: #fff; font-weight: 700; letter-spacing: 0.05em; background: {status_bg}; }}\n.grid {{ display: grid; grid-template-columns: repeat(4, 1fr); gap: 10px; margin-bottom: 18px; }}\n.card {{ border: 1px solid #d0d7de; border-radius: 6px; padding: 10px 12px; background: #f6f8fa; }}\n.card .k {{ font-size: 11px; text-transform: uppercase; color: #57606a; }}\n.card .v {{ font-size: 16px; font-weight: 600; margin-top: 2px; }}\ntable {{ width: 100%; border-collapse: collapse; margin-top: 12px; font-size: 13px; }}\nth, td {{ border: 1px solid #d0d7de; padding: 6px 8px; text-align: left; vertical-align: top; }}\nth {{ background: #f6f8fa; }}\n.sev-error {{ color: #b3261e; font-weight: 700; }}\n.sev-warning {{ color: #9a6700; font-weight: 700; }}\n.sev-info {{ color: #0969da; font-weight: 600; }}\nfooter {{ margin-top: 20px; font-size: 12px; color: #57606a; }}\n</style>\n</head>\n<body>"
    );
    let _ = writeln!(
        html,
        "<header><div><h1 style=\"margin:0;font-size:20px;\">Prepress Preflight Certificate</h1><div style=\"font-size:12px;color:#57606a;\">sorane-typeset &middot; Standard: {}</div></div><span class=\"badge\">{status_label}</span></header>",
        escape_html(&report.standard)
    );
    let _ = writeln!(
        html,
        "<section class=\"grid\">\
<div class=\"card\"><div class=\"k\">Pages</div><div class=\"v\">{}</div></div>\
<div class=\"card\"><div class=\"k\">Errors / Warnings</div><div class=\"v\">{} / {}</div></div>\
<div class=\"card\"><div class=\"k\">Max TAC</div><div class=\"v\">{}%</div></div>\
<div class=\"card\"><div class=\"k\">Min Image DPI</div><div class=\"v\">{min_dpi_str}</div></div>\
<div class=\"card\"><div class=\"k\">CMYK Images</div><div class=\"v\">{}</div></div>\
<div class=\"card\"><div class=\"k\">RGB Images</div><div class=\"v\">{}</div></div>\
<div class=\"card\"><div class=\"k\">Spot Colorants</div><div class=\"v\" style=\"font-size:13px;\">{spots_str}</div></div>\
<div class=\"card\"><div class=\"k\">Processing Steps</div><div class=\"v\" style=\"font-size:13px;\">{steps_str}</div></div>\
</section>",
        report.page_count,
        report.error_count,
        report.warning_count,
        report.max_tac_pct,
        report.cmyk_image_count,
        report.rgb_image_count
    );

    if report.findings.is_empty() {
        html.push_str("<p><strong>No preflight issues detected.</strong> Document meets all configured prepress checks.</p>\n");
    } else {
        html.push_str("<table><thead><tr><th>Rule</th><th>Severity</th><th>Page</th><th>Message</th></tr></thead><tbody>\n");
        for f in &report.findings {
            let (sev_cls, sev_txt) = match f.severity {
                PreflightSeverity::Error => ("sev-error", "ERROR"),
                PreflightSeverity::Warning => ("sev-warning", "WARNING"),
                PreflightSeverity::Info => ("sev-info", "INFO"),
            };
            let page_str = f
                .page
                .map(|p| p.to_string())
                .unwrap_or_else(|| "Doc".to_owned());
            let _ = writeln!(
                html,
                "<tr><td><code>{}</code></td><td class=\"{sev_cls}\">{sev_txt}</td><td>{page_str}</td><td>{}</td></tr>",
                escape_html(&f.code),
                escape_html(&f.message)
            );
        }
        html.push_str("</tbody></table>\n");
    }

    html.push_str("<footer>Generated deterministically by sorane-typeset commercial prepress preflight.</footer>\n</body>\n</html>\n");
    html
}
