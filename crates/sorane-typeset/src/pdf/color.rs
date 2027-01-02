// SPDX-License-Identifier: MIT OR Apache-2.0

//! PDF color-space conversion (`DeviceRGB`, `DeviceCMYK`, `Separation`), ICC CMM integration,
//! overprint resolution (`PF-08` / ISO 19593-1), blend modes, and gradient stops.

use krilla::{
    blend::BlendMode as KrillaBlendMode,
    color::{
        Color, cmyk, rgb,
        separation::{self, SeparationColorant, SeparationSpace},
    },
    num::NormalizedF32,
    paint::{Fill, FillRule, Stop, Stroke},
};

use crate::{
    TypesetError,
    inline::PaintColor,
    layout::DrawItem,
    style::{BlendMode, OverprintMode, ProcessingStep},
};

use super::{
    IccCmykTransform, PdfOptions, PrepressOptions, RenderingIntent, SeparationPlate, pdfx4,
};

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
pub(super) fn resolve_effective_overprint(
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

#[derive(Debug, Clone, Copy)]
pub(super) struct ColorRenderContext<'a> {
    pub(super) is_pdfx4: bool,
    pub(super) cmyk_capable: bool,
    pub(super) convert_neutral_black_to_k: bool,
    pub(super) cmm: Option<&'a IccCmykTransform>,
    pub(super) separation_plate: Option<SeparationPlate>,
}

pub(super) fn color_transform(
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
    pub(super) fn new(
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
    pub(super) fn process_inks(self, rgba: &crate::inline::ColorRgba) -> Option<[u8; 4]> {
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

/// Build PDF `Separation /All` registration color so printer marks appear on every separation plate.
pub(super) fn registration_krilla_color(cmyk_capable: bool) -> Color {
    let fallback = if cmyk_capable {
        cmyk::Color::new(255, 255, 255, 255).into()
    } else {
        rgb::Color::new(0, 0, 0).into()
    };
    let space = SeparationSpace::new(SeparationColorant::AllColorants, fallback);
    separation::Color::new(255, space).into()
}

/// Resolve an effective 8-bit `[c, m, y, k]` separation for `c` under `ctx`.
pub(super) fn resolve_cmyk_channels(c: &PaintColor, ctx: ColorRenderContext<'_>) -> [u8; 4] {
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

pub(super) fn to_krilla_color(c: &PaintColor, ctx: ColorRenderContext<'_>) -> Color {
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

pub(super) fn to_krilla_fill(c: &PaintColor, ctx: ColorRenderContext<'_>) -> Fill {
    Fill {
        paint: to_krilla_color(c, ctx).into(),
        opacity: NormalizedF32::new(f32::from(c.alpha()) / 255.0).unwrap_or(NormalizedF32::ONE),
        rule: FillRule::NonZero,
    }
}

pub(super) fn to_krilla_stroke(
    c: &PaintColor,
    width_pt: f32,
    ctx: ColorRenderContext<'_>,
) -> Stroke {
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

pub(super) fn to_krilla_blend_mode(mode: BlendMode) -> KrillaBlendMode {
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

pub(super) fn build_krilla_gradient_stops(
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
