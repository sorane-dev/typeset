// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust ICC v2/v4 RGB→CMYK Color Management Module (CMM) with Black Point Compensation,
//! rendering intents, and single-plate separation proof support.
//!
//! Parses ICC `B2A0` / `B2A1` / `B2A2` tags (`mft1`, `mft2`, and v4 `mBA ` LUTs) with
//! Bradford D65→D50 chromatic adaptation, CIE XYZ / L\*a\*b\* D50 PCS conversion, trilinear CLUT
//! interpolation, and deterministic GCR/UCR analytic fallback when a minimal ICC profile omits
//! `B2A*` lookup tables.

use serde::{Deserialize, Serialize};

use crate::TypesetError;

/// ICC rendering intent for sRGB → CMYK color separation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RenderingIntent {
    /// Perceptual intent (`B2A0`): compresses out-of-gamut colors smoothly while preserving visual relationships.
    #[default]
    Perceptual,
    /// Relative colorimetric intent (`B2A1`): maps in-gamut colors accurately and scales media white to D50.
    RelativeColorimetric,
    /// Saturation intent (`B2A2`): prioritizes vivid chroma for charts and business graphics.
    Saturation,
    /// Absolute colorimetric intent (`B2A1` without white-point scaling): preserves paper-white simulation.
    AbsoluteColorimetric,
}

impl RenderingIntent {
    /// Parse a CLI / TOML / JSON rendering intent label (case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "perceptual" | "0" => Ok(Self::Perceptual),
            "relative" | "relative-colorimetric" | "rel" | "1" => Ok(Self::RelativeColorimetric),
            "saturation" | "sat" | "2" => Ok(Self::Saturation),
            "absolute" | "absolute-colorimetric" | "abs" | "3" => Ok(Self::AbsoluteColorimetric),
            other => Err(format!(
                "unknown rendering intent {other:?}; expected perceptual, relative-colorimetric, saturation, or absolute-colorimetric"
            )),
        }
    }

    /// Canonical kebab-case CSS/CLI name.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Perceptual => "perceptual",
            Self::RelativeColorimetric => "relative-colorimetric",
            Self::Saturation => "saturation",
            Self::AbsoluteColorimetric => "absolute-colorimetric",
        }
    }
}

/// Process ink plate selector for single-channel monochrome separation proof rendering.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SeparationPlate {
    /// Cyan (C) plate proof.
    Cyan,
    /// Magenta (M) plate proof.
    Magenta,
    /// Yellow (Y) plate proof.
    Yellow,
    /// Black / Key (K) plate proof.
    Black,
}

impl SeparationPlate {
    /// Parse a CLI / TOML / JSON separation plate specifier (`c`/`cyan`, `m`/`magenta`, `y`/`yellow`, `k`/`black`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "c" | "cyan" => Ok(Self::Cyan),
            "m" | "magenta" => Ok(Self::Magenta),
            "y" | "yellow" => Ok(Self::Yellow),
            "k" | "black" | "key" => Ok(Self::Black),
            other => Err(format!(
                "unknown separation plate {other:?}; expected cyan (c), magenta (m), yellow (y), or black (k)"
            )),
        }
    }

    /// Extract the 0..=255 ink coverage for this plate from `[c, m, y, k]`.
    pub fn extract(self, cmyk: [u8; 4]) -> u8 {
        match self {
            Self::Cyan => cmyk[0],
            Self::Magenta => cmyk[1],
            Self::Yellow => cmyk[2],
            Self::Black => cmyk[3],
        }
    }

    /// Human-readable plate label for page slugs and preflight overlays.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cyan => "Cyan (C)",
            Self::Magenta => "Magenta (M)",
            Self::Yellow => "Yellow (Y)",
            Self::Black => "Black (K)",
        }
    }
}

/// D50 Profile Connection Space (PCS) white point (ICC.1:2010 Annex A).
const D50_WHITE: [f32; 3] = [0.96420, 1.00000, 0.82491];

/// ICC PCS encoding mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcsSpace {
    Xyz,
    Lab,
}

/// Parsed 1D ICC tone reproduction curve (`curv` or `para`).
#[derive(Debug, Clone)]
enum IccCurve {
    Identity,
    Gamma(f32),
    Table(Vec<f32>),
    Parametric { func_type: u16, params: [f32; 7] },
}

impl IccCurve {
    fn eval(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Identity => x,
            Self::Gamma(g) => x.powf(*g).clamp(0.0, 1.0),
            Self::Table(tbl) => {
                if tbl.is_empty() {
                    return x;
                }
                if tbl.len() == 1 {
                    return tbl[0];
                }
                let scaled = x * (tbl.len() - 1) as f32;
                let idx = (scaled.floor() as usize).min(tbl.len() - 2);
                let frac = scaled - idx as f32;
                (tbl[idx] * (1.0 - frac) + tbl[idx + 1] * frac).clamp(0.0, 1.0)
            }
            Self::Parametric { func_type, params } => {
                let [g, a, b, c, d, e, f] = *params;
                let y = match func_type {
                    0 => x.powf(g),
                    1 => {
                        if x >= -b / a.max(1e-6) {
                            (a * x + b).max(0.0).powf(g)
                        } else {
                            0.0
                        }
                    }
                    2 => {
                        if x >= -b / a.max(1e-6) {
                            (a * x + b).max(0.0).powf(g) + c
                        } else {
                            c
                        }
                    }
                    3 => {
                        if x >= d {
                            (a * x + b).max(0.0).powf(g)
                        } else {
                            c * x
                        }
                    }
                    4 => {
                        if x >= d {
                            (a * x + b).max(0.0).powf(g) + e
                        } else {
                            c * x + f
                        }
                    }
                    _ => x,
                };
                y.clamp(0.0, 1.0)
            }
        }
    }
}

/// Parsed 3-in × 4-out ICC B2A color lookup pipeline (`mft1`, `mft2`, or `mBA `).
#[derive(Debug, Clone)]
struct IccB2ALut {
    pcs: PcsSpace,
    /// Optional 3×3 matrix + 3 offset applied before CLUT (in PCS domain).
    matrix: Option<[[f32; 4]; 3]>,
    in_curves: [IccCurve; 3],
    mid_curves: Option<[IccCurve; 3]>,
    grid: [usize; 3],
    /// Normalized `[0.0, 1.0]` CLUT entries laid out as `(((i0 * g1) + i1) * g2 + i2) * 4`.
    clut: Vec<f32>,
    out_curves: [IccCurve; 4],
}

impl IccB2ALut {
    fn eval_pcs(&self, pcs_in: [f32; 3]) -> [f32; 4] {
        // 1. Input B-curves (for mBA) or input tables (for mft1/mft2).
        let mut v = [
            self.in_curves[0].eval(pcs_in[0]),
            self.in_curves[1].eval(pcs_in[1]),
            self.in_curves[2].eval(pcs_in[2]),
        ];
        // 2. Optional 3×3 + offset matrix.
        if let Some(m) = self.matrix {
            v = [
                (m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3]).clamp(0.0, 1.0),
                (m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3]).clamp(0.0, 1.0),
                (m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3]).clamp(0.0, 1.0),
            ];
        }
        // 3. Optional M-curves (`mBA `).
        if let Some(ref mc) = self.mid_curves {
            v = [mc[0].eval(v[0]), mc[1].eval(v[1]), mc[2].eval(v[2])];
        }
        // 4. Trilinear CLUT interpolation.
        let cmyk_raw = self.sample_clut(v);
        // 5. Output curves.
        [
            self.out_curves[0].eval(cmyk_raw[0]),
            self.out_curves[1].eval(cmyk_raw[1]),
            self.out_curves[2].eval(cmyk_raw[2]),
            self.out_curves[3].eval(cmyk_raw[3]),
        ]
    }

    fn sample_clut(&self, v: [f32; 3]) -> [f32; 4] {
        let [g0, g1, g2] = self.grid;
        if g0 < 2 || g1 < 2 || g2 < 2 || self.clut.len() < g0 * g1 * g2 * 4 {
            return [0.0, 0.0, 0.0, 0.0];
        }
        let s0 = v[0].clamp(0.0, 1.0) * (g0 - 1) as f32;
        let s1 = v[1].clamp(0.0, 1.0) * (g1 - 1) as f32;
        let s2 = v[2].clamp(0.0, 1.0) * (g2 - 1) as f32;

        let i0 = (s0.floor() as usize).min(g0 - 2);
        let i1 = (s1.floor() as usize).min(g1 - 2);
        let i2 = (s2.floor() as usize).min(g2 - 2);
        let f0 = s0 - i0 as f32;
        let f1 = s1 - i1 as f32;
        let f2 = s2 - i2 as f32;

        let idx = |a: usize, b: usize, c: usize| -> usize { ((a * g1 + b) * g2 + c) * 4 };
        let corners = [
            (idx(i0, i1, i2), (1.0 - f0) * (1.0 - f1) * (1.0 - f2)),
            (idx(i0, i1, i2 + 1), (1.0 - f0) * (1.0 - f1) * f2),
            (idx(i0, i1 + 1, i2), (1.0 - f0) * f1 * (1.0 - f2)),
            (idx(i0, i1 + 1, i2 + 1), (1.0 - f0) * f1 * f2),
            (idx(i0 + 1, i1, i2), f0 * (1.0 - f1) * (1.0 - f2)),
            (idx(i0 + 1, i1, i2 + 1), f0 * (1.0 - f1) * f2),
            (idx(i0 + 1, i1 + 1, i2), f0 * f1 * (1.0 - f2)),
            (idx(i0 + 1, i1 + 1, i2 + 1), f0 * f1 * f2),
        ];

        let mut out = [0.0_f32; 4];
        for (base, w) in corners {
            for (ch, acc) in out.iter_mut().enumerate() {
                *acc += self.clut[base + ch] * w;
            }
        }
        out
    }
}

/// Resolution of the pre-baked sRGB→CMYK 3D acceleration grid (`17³ = 4913` nodes, ~19 KiB).
const CACHE_GRID: usize = 17;

/// Deterministic Pure Rust sRGB → DeviceCMYK ICC Color Management Transform.
#[derive(Debug, Clone)]
pub struct IccCmykTransform {
    intent: RenderingIntent,
    bpc: bool,
    uses_icc_lut: bool,
    media_white: [f32; 3],
    media_black: [f32; 3],
    lut: Option<IccB2ALut>,
    /// Pre-evaluated 17³ sRGB→CMYK lookup table (`[c, m, y, k]` in `0.0..=255.0`) for fast raster separation.
    fast_grid: Vec<[f32; 4]>,
}

impl IccCmykTransform {
    /// Build a deterministic sRGB → CMYK transform from an ICC v2/v4 CMYK output profile.
    ///
    /// Parses `wtpt`, `bkpt`, and the intent-appropriate `B2A0` / `B2A1` / `B2A2` LUT tag
    /// (`mft1`, `mft2`, or `mBA `). When a minimal ICC profile does not embed a `B2A*` table,
    /// falls back cleanly to a deterministic CIE Lab D50 + GCR/UCR analytic separation model.
    pub fn from_cmyk_icc(
        icc_bytes: &[u8],
        intent: RenderingIntent,
        bpc: bool,
    ) -> Result<Self, TypesetError> {
        if icc_bytes.len() < 128 || &icc_bytes[36..40] != b"acsp" {
            return Err(TypesetError::PdfEncode(
                "invalid ICC profile header for RGB->CMYK CMM".to_owned(),
            ));
        }
        if &icc_bytes[16..20] != b"CMYK" {
            return Err(TypesetError::PdfEncode(
                "RGB->CMYK CMM requires a 4-channel CMYK ICC profile".to_owned(),
            ));
        }
        let pcs = match &icc_bytes[20..24] {
            b"Lab " => PcsSpace::Lab,
            _ => PcsSpace::Xyz,
        };
        let tags = parse_icc_tag_table(icc_bytes);
        let media_white = find_tag(&tags, b"wtpt")
            .and_then(|(off, sz)| parse_xyz_tag(icc_bytes.get(off..off + sz)?))
            .unwrap_or(D50_WHITE);
        let media_black = find_tag(&tags, b"bkpt")
            .and_then(|(off, sz)| parse_xyz_tag(icc_bytes.get(off..off + sz)?))
            .unwrap_or([0.008, 0.008, 0.007]);

        let preferred_tags: &[&[u8; 4]] = match intent {
            RenderingIntent::Perceptual => &[b"B2A0", b"B2A1", b"B2A2"],
            RenderingIntent::RelativeColorimetric | RenderingIntent::AbsoluteColorimetric => {
                &[b"B2A1", b"B2A0", b"B2A2"]
            }
            RenderingIntent::Saturation => &[b"B2A2", b"B2A0", b"B2A1"],
        };
        let mut parsed_lut = None;
        for sig in preferred_tags {
            if let Some((off, sz)) = find_tag(&tags, sig)
                && let Some(slice) = icc_bytes.get(off..off + sz)
                && let Some(lut) = parse_b2a_tag(slice, pcs)
            {
                parsed_lut = Some(lut);
                break;
            }
        }

        let uses_icc_lut = parsed_lut.is_some();
        let mut tf = Self {
            intent,
            bpc,
            uses_icc_lut,
            media_white,
            media_black,
            lut: parsed_lut,
            fast_grid: Vec::new(),
        };
        tf.bake_fast_grid();
        Ok(tf)
    }

    /// Build a deterministic analytic GCR/UCR sRGB → CMYK transform without an ICC LUT table.
    pub fn analytic_fallback(intent: RenderingIntent, bpc: bool) -> Self {
        let mut tf = Self {
            intent,
            bpc,
            uses_icc_lut: false,
            media_white: D50_WHITE,
            media_black: [0.008, 0.008, 0.007],
            lut: None,
            fast_grid: Vec::new(),
        };
        tf.bake_fast_grid();
        tf
    }

    /// Return `true` when an embedded ICC `B2A*` lookup table was parsed from the profile.
    pub fn uses_icc_lut(&self) -> bool {
        self.uses_icc_lut
    }

    /// Return the configured ICC rendering intent.
    pub fn intent(&self) -> RenderingIntent {
        self.intent
    }

    /// Return whether Black Point Compensation (BPC) is enabled.
    pub fn black_point_compensation(&self) -> bool {
        self.bpc
    }

    /// Convert a single 8-bit sRGB triple into 8-bit DeviceCMYK `[c, m, y, k]`.
    pub fn srgb_to_cmyk(&self, r: u8, g: u8, b: u8) -> [u8; 4] {
        // Exact paper white stays 0% ink across all intents except absolute paper simulation.
        if r == 255 && g == 255 && b == 255 && self.intent != RenderingIntent::AbsoluteColorimetric
        {
            return [0, 0, 0, 0];
        }
        let f = self.eval_srgb_exact(r, g, b);
        [
            f[0].round().clamp(0.0, 255.0) as u8,
            f[1].round().clamp(0.0, 255.0) as u8,
            f[2].round().clamp(0.0, 255.0) as u8,
            f[3].round().clamp(0.0, 255.0) as u8,
        ]
    }

    /// Fast trilinear-interpolated sRGB → CMYK conversion for raster image pixels.
    pub fn srgb_to_cmyk_fast(&self, r: u8, g: u8, b: u8) -> [u8; 4] {
        if r == 255 && g == 255 && b == 255 && self.intent != RenderingIntent::AbsoluteColorimetric
        {
            return [0, 0, 0, 0];
        }
        let scale = (CACHE_GRID - 1) as f32 / 255.0;
        let sr = f32::from(r) * scale;
        let sg = f32::from(g) * scale;
        let sb = f32::from(b) * scale;
        let ir = (sr.floor() as usize).min(CACHE_GRID - 2);
        let ig = (sg.floor() as usize).min(CACHE_GRID - 2);
        let ib = (sb.floor() as usize).min(CACHE_GRID - 2);
        let fr = sr - ir as f32;
        let fg = sg - ig as f32;
        let fb = sb - ib as f32;

        let idx = |a: usize, c: usize, d: usize| -> usize { (a * CACHE_GRID + c) * CACHE_GRID + d };
        let corners = [
            (idx(ir, ig, ib), (1.0 - fr) * (1.0 - fg) * (1.0 - fb)),
            (idx(ir, ig, ib + 1), (1.0 - fr) * (1.0 - fg) * fb),
            (idx(ir, ig + 1, ib), (1.0 - fr) * fg * (1.0 - fb)),
            (idx(ir, ig + 1, ib + 1), (1.0 - fr) * fg * fb),
            (idx(ir + 1, ig, ib), fr * (1.0 - fg) * (1.0 - fb)),
            (idx(ir + 1, ig, ib + 1), fr * (1.0 - fg) * fb),
            (idx(ir + 1, ig + 1, ib), fr * fg * (1.0 - fb)),
            (idx(ir + 1, ig + 1, ib + 1), fr * fg * fb),
        ];
        let mut out = [0.0_f32; 4];
        for (k, w) in corners {
            let v = self.fast_grid[k];
            for ch in 0..4 {
                out[ch] += v[ch] * w;
            }
        }
        [
            out[0].round().clamp(0.0, 255.0) as u8,
            out[1].round().clamp(0.0, 255.0) as u8,
            out[2].round().clamp(0.0, 255.0) as u8,
            out[3].round().clamp(0.0, 255.0) as u8,
        ]
    }

    fn bake_fast_grid(&mut self) {
        let total = CACHE_GRID * CACHE_GRID * CACHE_GRID;
        let mut grid = Vec::with_capacity(total);
        for ir in 0..CACHE_GRID {
            let r = ((ir * 255) / (CACHE_GRID - 1)) as u8;
            for ig in 0..CACHE_GRID {
                let g = ((ig * 255) / (CACHE_GRID - 1)) as u8;
                for ib in 0..CACHE_GRID {
                    let b = ((ib * 255) / (CACHE_GRID - 1)) as u8;
                    grid.push(self.eval_srgb_exact(r, g, b));
                }
            }
        }
        self.fast_grid = grid;
    }

    fn eval_srgb_exact(&self, r: u8, g: u8, b: u8) -> [f32; 4] {
        let mut xyz = srgb_to_xyz_d50(r, g, b);

        // Absolute colorimetric: undo media white point normalization relative to D50.
        if self.intent == RenderingIntent::AbsoluteColorimetric {
            for ch in 0..3 {
                if self.media_white[ch] > 1e-4 {
                    xyz[ch] = (xyz[ch] * (D50_WHITE[ch] / self.media_white[ch])).max(0.0);
                }
            }
        }

        // Adobe Black Point Compensation (linear XYZ scaling from [0, D50] to [media_black, D50]).
        if self.bpc && self.intent != RenderingIntent::AbsoluteColorimetric {
            let bp_y = self.media_black[1].clamp(0.0, 0.12);
            let scale = 1.0 - bp_y;
            for ch in 0..3 {
                let dst_b = D50_WHITE[ch] * bp_y;
                xyz[ch] = (xyz[ch] * scale + dst_b).clamp(0.0, D50_WHITE[ch] * 1.999);
            }
        }

        if let Some(ref lut) = self.lut {
            let pcs_encoded = match lut.pcs {
                PcsSpace::Xyz => {
                    // ICC u1Fixed15Number XYZ range: [0.0, 1 + 32767/32768]
                    let max_xyz = 1.0 + 32767.0 / 32768.0;
                    [
                        (xyz[0] / max_xyz).clamp(0.0, 1.0),
                        (xyz[1] / max_xyz).clamp(0.0, 1.0),
                        (xyz[2] / max_xyz).clamp(0.0, 1.0),
                    ]
                }
                PcsSpace::Lab => {
                    let [l, a, bb] = xyz_d50_to_lab(xyz);
                    [
                        (l / 100.0).clamp(0.0, 1.0),
                        ((a + 128.0) / 255.0).clamp(0.0, 1.0),
                        ((bb + 128.0) / 255.0).clamp(0.0, 1.0),
                    ]
                }
            };
            let cmyk = lut.eval_pcs(pcs_encoded);
            return [
                cmyk[0] * 255.0,
                cmyk[1] * 255.0,
                cmyk[2] * 255.0,
                cmyk[3] * 255.0,
            ];
        }

        // Deterministic analytic GCR/UCR press-calibrated fallback (TAC capped <= 300%).
        analytic_srgb_to_cmyk(r, g, b, self.intent, self.bpc)
    }
}

/// Convert sRGB `[0..=255]` to CIE XYZ (D50) via sRGB inverse companding + Bradford D65→D50 matrix.
fn srgb_to_xyz_d50(r: u8, g: u8, b: u8) -> [f32; 3] {
    let lin = |u: u8| -> f32 {
        let s = f32::from(u) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let rl = lin(r);
    let gl = lin(g);
    let bl = lin(b);
    // Combined sRGB (D65) -> XYZ D50 (Bradford chromatic adaptation, ICC.1:2010 standard matrix).
    [
        0.4360747 * rl + 0.3850649 * gl + 0.1430804 * bl,
        0.2225045 * rl + 0.7168786 * gl + 0.0606169 * bl,
        0.0139322 * rl + 0.0971045 * gl + 0.7141733 * bl,
    ]
}

/// Convert CIE XYZ (D50) to CIE L\*a\*b\* (D50).
fn xyz_d50_to_lab(xyz: [f32; 3]) -> [f32; 3] {
    let f = |t: f32| -> f32 {
        if t > 0.00885645 {
            t.cbrt()
        } else {
            7.787037 * t + 16.0 / 116.0
        }
    };
    let fx = f((xyz[0] / D50_WHITE[0]).max(0.0));
    let fy = f((xyz[1] / D50_WHITE[1]).max(0.0));
    let fz = f((xyz[2] / D50_WHITE[2]).max(0.0));
    let l = (116.0 * fy - 16.0).clamp(0.0, 100.0);
    let a = (500.0 * (fx - fy)).clamp(-128.0, 127.0);
    let b = (200.0 * (fy - fz)).clamp(-128.0, 127.0);
    [l, a, b]
}

/// Analytic GCR/UCR offset-press sRGB → CMYK model (bounded to TAC <= 300%).
fn analytic_srgb_to_cmyk(r: u8, g: u8, b: u8, intent: RenderingIntent, bpc: bool) -> [f32; 4] {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;

    // Raw CMY complement.
    let mut c = 1.0 - rf;
    let mut m = 1.0 - gf;
    let mut y = 1.0 - bf;

    // Adjust chroma slightly by rendering intent (saturation boosts primary separation;
    // perceptual softens extreme ink combinations).
    let (gcr_strength, k_start, max_tac) = match intent {
        RenderingIntent::Perceptual => (0.78_f32, 0.15_f32, 2.95_f32),
        RenderingIntent::RelativeColorimetric => (0.72_f32, 0.20_f32, 3.00_f32),
        RenderingIntent::Saturation => (0.85_f32, 0.10_f32, 2.95_f32),
        RenderingIntent::AbsoluteColorimetric => (0.70_f32, 0.22_f32, 3.00_f32),
    };

    let min_cmy = c.min(m).min(y);
    let k_base = if min_cmy > k_start {
        let t = ((min_cmy - k_start) / (1.0 - k_start)).clamp(0.0, 1.0);
        // Smooth medium-GCR curve.
        min_cmy * gcr_strength * t.powf(0.85)
    } else {
        0.0
    };
    let mut k = if bpc {
        k_base.clamp(0.0, 0.96)
    } else {
        k_base.clamp(0.0, 1.0)
    };

    // Subtract UCR/GCR neutral component from CMY with slight cyan gray-balance bias
    // matching Japan Color / FOGRA39 coated ink balance.
    if k > 0.0 {
        let denom = (1.0 - k * 0.85).max(0.05);
        c = ((c - k * 0.92) / denom).clamp(0.0, 1.0);
        m = ((m - k * 0.98) / denom).clamp(0.0, 1.0);
        y = ((y - k * 0.98) / denom).clamp(0.0, 1.0);
    }

    // Pure saturation boost for Saturation intent on chromatic colors.
    if intent == RenderingIntent::Saturation {
        let max_cmy = c.max(m).max(y);
        let min2 = c.min(m).min(y);
        if max_cmy - min2 > 0.05 {
            c = ((c - min2 * 0.15) * 1.05).clamp(0.0, 1.0);
            m = ((m - min2 * 0.15) * 1.05).clamp(0.0, 1.0);
            y = ((y - min2 * 0.15) * 1.05).clamp(0.0, 1.0);
        }
    }

    // Enforce TAC <= max_tac (<= 300%) while preserving K density.
    let sum = c + m + y + k;
    if sum > max_tac {
        let cmy_sum = (c + m + y).max(1e-4);
        let avail = (max_tac - k).max(0.0);
        let factor = (avail / cmy_sum).min(1.0);
        c *= factor;
        m *= factor;
        y *= factor;
        k = (k + (sum - max_tac) * 0.15).clamp(0.0, 1.0);
    }

    [c * 255.0, m * 255.0, y * 255.0, k * 255.0]
}

fn read_u16_be(data: &[u8], off: usize) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn read_u32_be(data: &[u8], off: usize) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_s15fixed16(data: &[u8], off: usize) -> Option<f32> {
    let raw = read_u32_be(data, off)? as i32;
    Some(raw as f32 / 65536.0)
}

fn parse_icc_tag_table(icc: &[u8]) -> Vec<([u8; 4], usize, usize)> {
    let Some(count) = read_u32_be(icc, 128).map(|n| (n as usize).min(256)) else {
        return Vec::new();
    };
    let mut tags = Vec::with_capacity(count);
    for i in 0..count {
        let base = 132 + i * 12;
        let Some(rec) = icc.get(base..base + 12) else {
            break;
        };
        let sig = [rec[0], rec[1], rec[2], rec[3]];
        let off = u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]]) as usize;
        let sz = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]) as usize;
        if off.checked_add(sz).is_some_and(|end| end <= icc.len()) {
            tags.push((sig, off, sz));
        }
    }
    tags
}

fn find_tag(tags: &[([u8; 4], usize, usize)], sig: &[u8; 4]) -> Option<(usize, usize)> {
    tags.iter()
        .find(|(s, _, _)| s == sig)
        .map(|(_, off, sz)| (*off, *sz))
}

fn parse_xyz_tag(slice: &[u8]) -> Option<[f32; 3]> {
    if slice.len() < 20 || &slice[0..4] != b"XYZ " {
        return None;
    }
    Some([
        read_s15fixed16(slice, 8)?,
        read_s15fixed16(slice, 12)?,
        read_s15fixed16(slice, 16)?,
    ])
}

fn parse_curve_tag(slice: &[u8]) -> Option<IccCurve> {
    if slice.len() < 12 {
        return None;
    }
    match &slice[0..4] {
        b"curv" => {
            let count = read_u32_be(slice, 8)? as usize;
            if count == 0 {
                return Some(IccCurve::Identity);
            }
            if count == 1 {
                let raw = read_u16_be(slice, 12)?;
                return Some(IccCurve::Gamma(f32::from(raw) / 256.0));
            }
            if count > 65536 || 12 + count * 2 > slice.len() {
                return None;
            }
            let mut tbl = Vec::with_capacity(count);
            for i in 0..count {
                tbl.push(f32::from(read_u16_be(slice, 12 + i * 2)?) / 65535.0);
            }
            Some(IccCurve::Table(tbl))
        }
        b"para" => {
            let func_type = read_u16_be(slice, 8)?;
            let expected = match func_type {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => return None,
            };
            let mut params = [0.0_f32; 7];
            for (i, slot) in params.iter_mut().take(expected).enumerate() {
                *slot = read_s15fixed16(slice, 12 + i * 4)?;
            }
            Some(IccCurve::Parametric { func_type, params })
        }
        _ => None,
    }
}

fn parse_b2a_tag(slice: &[u8], pcs: PcsSpace) -> Option<IccB2ALut> {
    if slice.len() < 32 {
        return None;
    }
    match &slice[0..4] {
        b"mft1" => parse_mft1(slice, pcs),
        b"mft2" => parse_mft2(slice, pcs),
        b"mBA " => parse_mba(slice, pcs),
        _ => None,
    }
}

fn parse_mft1(slice: &[u8], pcs: PcsSpace) -> Option<IccB2ALut> {
    if slice.len() < 48 {
        return None;
    }
    let in_ch = slice[8] as usize;
    let out_ch = slice[9] as usize;
    let grid = slice[10] as usize;
    if in_ch != 3 || out_ch != 4 || !(2..=64).contains(&grid) {
        return None;
    }
    let mut matrix = [[0.0_f32; 4]; 3];
    for (r, row) in matrix.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate().take(3) {
            *cell = read_s15fixed16(slice, 12 + (r * 3 + c) * 4)?;
        }
    }
    let is_identity_mat = (matrix[0][0] - 1.0).abs() < 1e-4
        && (matrix[1][1] - 1.0).abs() < 1e-4
        && (matrix[2][2] - 1.0).abs() < 1e-4
        && matrix[0][1].abs() < 1e-4
        && matrix[0][2].abs() < 1e-4
        && matrix[1][0].abs() < 1e-4
        && matrix[1][2].abs() < 1e-4
        && matrix[2][0].abs() < 1e-4
        && matrix[2][1].abs() < 1e-4;

    let mut pos = 48usize;
    let mut in_curves = [IccCurve::Identity, IccCurve::Identity, IccCurve::Identity];
    for slot in &mut in_curves {
        let tbl_slice = slice.get(pos..pos + 256)?;
        *slot = IccCurve::Table(tbl_slice.iter().map(|&b| f32::from(b) / 255.0).collect());
        pos += 256;
    }
    let clut_len = grid.checked_pow(3)?.checked_mul(4)?;
    let clut_slice = slice.get(pos..pos + clut_len)?;
    let clut = clut_slice.iter().map(|&b| f32::from(b) / 255.0).collect();
    pos += clut_len;

    let mut out_curves = [
        IccCurve::Identity,
        IccCurve::Identity,
        IccCurve::Identity,
        IccCurve::Identity,
    ];
    for slot in &mut out_curves {
        let tbl_slice = slice.get(pos..pos + 256)?;
        *slot = IccCurve::Table(tbl_slice.iter().map(|&b| f32::from(b) / 255.0).collect());
        pos += 256;
    }
    Some(IccB2ALut {
        pcs,
        matrix: (!is_identity_mat && pcs == PcsSpace::Xyz).then_some(matrix),
        in_curves,
        mid_curves: None,
        grid: [grid, grid, grid],
        clut,
        out_curves,
    })
}

fn parse_mft2(slice: &[u8], pcs: PcsSpace) -> Option<IccB2ALut> {
    if slice.len() < 52 {
        return None;
    }
    let in_ch = slice[8] as usize;
    let out_ch = slice[9] as usize;
    let grid = slice[10] as usize;
    if in_ch != 3 || out_ch != 4 || !(2..=64).contains(&grid) {
        return None;
    }
    let mut matrix = [[0.0_f32; 4]; 3];
    for (r, row) in matrix.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate().take(3) {
            *cell = read_s15fixed16(slice, 12 + (r * 3 + c) * 4)?;
        }
    }
    let is_identity_mat = (matrix[0][0] - 1.0).abs() < 1e-4
        && (matrix[1][1] - 1.0).abs() < 1e-4
        && (matrix[2][2] - 1.0).abs() < 1e-4
        && matrix[0][1].abs() < 1e-4
        && matrix[0][2].abs() < 1e-4
        && matrix[1][0].abs() < 1e-4
        && matrix[1][2].abs() < 1e-4
        && matrix[2][0].abs() < 1e-4
        && matrix[2][1].abs() < 1e-4;

    let in_entries = read_u16_be(slice, 48)? as usize;
    let out_entries = read_u16_be(slice, 50)? as usize;
    if !(2..=4096).contains(&in_entries) || !(2..=4096).contains(&out_entries) {
        return None;
    }

    let mut pos = 52usize;
    let mut in_curves = [IccCurve::Identity, IccCurve::Identity, IccCurve::Identity];
    for slot in &mut in_curves {
        let mut tbl = Vec::with_capacity(in_entries);
        for _ in 0..in_entries {
            tbl.push(f32::from(read_u16_be(slice, pos)?) / 65535.0);
            pos += 2;
        }
        *slot = IccCurve::Table(tbl);
    }

    let clut_entries = grid.checked_pow(3)?.checked_mul(4)?;
    let mut clut = Vec::with_capacity(clut_entries);
    for _ in 0..clut_entries {
        clut.push(f32::from(read_u16_be(slice, pos)?) / 65535.0);
        pos += 2;
    }

    let mut out_curves = [
        IccCurve::Identity,
        IccCurve::Identity,
        IccCurve::Identity,
        IccCurve::Identity,
    ];
    for slot in &mut out_curves {
        let mut tbl = Vec::with_capacity(out_entries);
        for _ in 0..out_entries {
            tbl.push(f32::from(read_u16_be(slice, pos)?) / 65535.0);
            pos += 2;
        }
        *slot = IccCurve::Table(tbl);
    }

    Some(IccB2ALut {
        pcs,
        matrix: (!is_identity_mat && pcs == PcsSpace::Xyz).then_some(matrix),
        in_curves,
        mid_curves: None,
        grid: [grid, grid, grid],
        clut,
        out_curves,
    })
}

fn parse_mba(slice: &[u8], pcs: PcsSpace) -> Option<IccB2ALut> {
    if slice.len() < 32 {
        return None;
    }
    let in_ch = slice[8] as usize;
    let out_ch = slice[9] as usize;
    if in_ch != 3 || out_ch != 4 {
        return None;
    }
    let b_off = read_u32_be(slice, 12)? as usize;
    let mat_off = read_u32_be(slice, 16)? as usize;
    let m_off = read_u32_be(slice, 20)? as usize;
    let clut_off = read_u32_be(slice, 24)? as usize;
    let a_off = read_u32_be(slice, 28)? as usize;

    let parse_curve_seq = |start: usize, count: usize| -> Option<Vec<IccCurve>> {
        if start == 0 {
            return Some(vec![IccCurve::Identity; count]);
        }
        let mut pos = start;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let sub = slice.get(pos..)?;
            let curve = parse_curve_tag(sub)?;
            let byte_len = match &sub[0..4] {
                b"curv" => 12 + (read_u32_be(sub, 8)? as usize) * 2,
                b"para" => {
                    let ft = read_u16_be(sub, 8)?;
                    let n = match ft {
                        0 => 1,
                        1 => 3,
                        2 => 4,
                        3 => 5,
                        4 => 7,
                        _ => return None,
                    };
                    12 + n * 4
                }
                _ => return None,
            };
            // Curves in mBA are 4-byte aligned.
            pos = pos.checked_add((byte_len + 3) & !3)?;
            out.push(curve);
        }
        Some(out)
    };

    let b_vec = parse_curve_seq(b_off, 3)?;
    let in_curves = [b_vec[0].clone(), b_vec[1].clone(), b_vec[2].clone()];

    let matrix = if mat_off != 0 && mat_off + 48 <= slice.len() {
        let mut m = [[0.0_f32; 4]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate().take(3) {
                *cell = read_s15fixed16(slice, mat_off + (r * 3 + c) * 4)?;
            }
            row[3] = read_s15fixed16(slice, mat_off + 36 + r * 4)?;
        }
        Some(m)
    } else {
        None
    };

    let mid_curves = if m_off != 0 {
        let mv = parse_curve_seq(m_off, 3)?;
        Some([mv[0].clone(), mv[1].clone(), mv[2].clone()])
    } else {
        None
    };

    if clut_off == 0 || clut_off + 20 > slice.len() {
        return None;
    }
    let g0 = slice[clut_off] as usize;
    let g1 = slice[clut_off + 1] as usize;
    let g2 = slice[clut_off + 2] as usize;
    let precision = slice[clut_off + 16];
    if !(2..=64).contains(&g0) || !(2..=64).contains(&g1) || !(2..=64).contains(&g2) {
        return None;
    }
    let total_vals = g0.checked_mul(g1)?.checked_mul(g2)?.checked_mul(4)?;
    let data_start = clut_off + 20;
    let clut = match precision {
        1 => {
            let raw = slice.get(data_start..data_start + total_vals)?;
            raw.iter().map(|&b| f32::from(b) / 255.0).collect()
        }
        2 => {
            let mut out = Vec::with_capacity(total_vals);
            for i in 0..total_vals {
                out.push(f32::from(read_u16_be(slice, data_start + i * 2)?) / 65535.0);
            }
            out
        }
        _ => return None,
    };

    let a_vec = parse_curve_seq(a_off, 4)?;
    let out_curves = [
        a_vec[0].clone(),
        a_vec[1].clone(),
        a_vec[2].clone(),
        a_vec[3].clone(),
    ];

    Some(IccB2ALut {
        pcs,
        matrix,
        in_curves,
        mid_curves,
        grid: [g0, g1, g2],
        clut,
        out_curves,
    })
}
