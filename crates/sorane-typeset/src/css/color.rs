// SPDX-License-Identifier: MIT OR Apache-2.0

//! Print-aware CSS color parsing (`sRGB`, `device-cmyk()`, and PDF `Separation` spot colors).

use serde::Serialize;

/// 8-bit sRGBA color literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ColorRgba {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

impl ColorRgba {
    /// Opaque black (`#000000`).
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    /// Opaque white (`#ffffff`).
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    /// Construct an opaque RGB color.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

/// Print-aware paint color supporting sRGB, `DeviceCMYK`, and PDF `Separation` spot colorants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum PaintColor {
    /// Standard 8-bit sRGBA color.
    Rgba(ColorRgba),
    /// Commercial print CMYK channels (`0..=255`, representing `0%..=100%`) plus alpha (`0..=255`).
    Cmyk {
        /// Cyan (`0..=255`).
        c: u8,
        /// Magenta (`0..=255`).
        m: u8,
        /// Yellow (`0..=255`).
        y: u8,
        /// Key/Black (`0..=255`).
        k: u8,
        /// Opacity (`0..=255`).
        a: u8,
    },
    /// PDF `Separation` spot colorant (e.g. Pantone / DIC / custom ink) with tint and fallback.
    Spot {
        /// Colorant name written into the PDF `/Separation` color space (e.g. `"Pantone 186 C"`).
        name: String,
        /// Ink tint (`0..=255`, representing `0%..=100%`).
        tint: u8,
        /// sRGB fallback color used on non-spot devices and rasterizers.
        fallback: ColorRgba,
        /// Optional CMYK fallback `[c, m, y, k]` (`0..=255` each) used as the PDF `/Separation`
        /// alternate color space in commercial offset workflows (ISO 15930-7).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback_cmyk: Option<[u8; 4]>,
    },
}

impl PaintColor {
    /// Opaque black (`#000000`).
    pub const BLACK: Self = Self::Rgba(ColorRgba::BLACK);
    /// Opaque white (`#ffffff`).
    pub const WHITE: Self = Self::Rgba(ColorRgba::WHITE);

    /// Construct an opaque sRGB paint color.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::Rgba(ColorRgba::rgb(r, g, b))
    }

    /// Construct an opaque CMYK paint color (`0..=255` per channel).
    pub const fn cmyk(c: u8, m: u8, y: u8, k: u8) -> Self {
        Self::Cmyk { c, m, y, k, a: 255 }
    }

    /// Construct a spot/separation paint color with tint (`0..=255`) and sRGB fallback.
    pub fn spot(name: impl Into<String>, tint: u8, fallback: ColorRgba) -> Self {
        Self::Spot {
            name: name.into(),
            tint,
            fallback,
            fallback_cmyk: None,
        }
    }

    /// Construct a spot/separation paint color with tint (`0..=255`) and CMYK fallback channels
    /// (`0..=255` each), automatically deriving an approximate sRGB fallback for previews.
    pub fn spot_cmyk(name: impl Into<String>, tint: u8, c: u8, m: u8, y: u8, k: u8) -> Self {
        let approx = Self::Cmyk { c, m, y, k, a: 255 }.to_rgba_fallback();
        Self::Spot {
            name: name.into(),
            tint,
            fallback: approx,
            fallback_cmyk: Some([c, m, y, k]),
        }
    }

    /// Extract the effective opacity channel (`0..=255`).
    pub const fn alpha(&self) -> u8 {
        match self {
            Self::Rgba(c) => c.a,
            Self::Cmyk { a, .. } => *a,
            Self::Spot { .. } => 255,
        }
    }

    /// Convert to an sRGBA fallback color (used for raster previews and legacy RGB fields).
    pub fn to_rgba_fallback(&self) -> ColorRgba {
        match self {
            Self::Rgba(c) => *c,
            Self::Cmyk { c, m, y, k, a } => {
                let cf = f32::from(*c) / 255.0;
                let mf = f32::from(*m) / 255.0;
                let yf = f32::from(*y) / 255.0;
                let kf = f32::from(*k) / 255.0;
                let r = (255.0 * (1.0 - cf) * (1.0 - kf)).round().clamp(0.0, 255.0) as u8;
                let g = (255.0 * (1.0 - mf) * (1.0 - kf)).round().clamp(0.0, 255.0) as u8;
                let b = (255.0 * (1.0 - yf) * (1.0 - kf)).round().clamp(0.0, 255.0) as u8;
                ColorRgba { r, g, b, a: *a }
            }
            Self::Spot { fallback, .. } => *fallback,
        }
    }
}

impl From<ColorRgba> for PaintColor {
    fn from(value: ColorRgba) -> Self {
        Self::Rgba(value)
    }
}

fn parse_unit_or_pct_u8(raw: &str) -> Option<u8> {
    let s = raw.trim();
    if let Some(pct) = s.strip_suffix('%') {
        let v = pct.trim().parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some((v.clamp(0.0, 100.0) / 100.0 * 255.0).round() as u8)
    } else {
        let v = s.parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}

fn parse_device_cmyk(inner: &str) -> Option<PaintColor> {
    let (main, slash_alpha) = match inner.split_once('/') {
        Some((l, r)) => (l.trim(), Some(r.trim())),
        None => (inner.trim(), None),
    };
    let tokens: Vec<&str> = if main.contains(',') {
        main.split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect()
    } else {
        main.split_ascii_whitespace().collect()
    };
    if tokens.len() < 4 {
        return None;
    }
    let c = parse_unit_or_pct_u8(tokens[0])?;
    let m = parse_unit_or_pct_u8(tokens[1])?;
    let y = parse_unit_or_pct_u8(tokens[2])?;
    let k = parse_unit_or_pct_u8(tokens[3])?;
    let a = if let Some(alpha_tok) = slash_alpha {
        parse_unit_or_pct_u8(alpha_tok)?
    } else if let Some(alpha_tok) = tokens.get(4) {
        parse_unit_or_pct_u8(alpha_tok)?
    } else {
        255
    };
    Some(PaintColor::Cmyk { c, m, y, k, a })
}

fn split_top_level_spot_args(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut has_top_comma = false;
    for ch in s.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                has_top_comma = true;
                break;
            }
            _ => {}
        }
    }
    depth = 0;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if has_top_comma && depth == 0 => {
                let tok = s[start..idx].trim();
                if !tok.is_empty() {
                    parts.push(tok);
                }
                start = idx + 1;
            }
            c if !has_top_comma && depth == 0 && c.is_ascii_whitespace() => {
                let tok = s[start..idx].trim();
                if !tok.is_empty() {
                    parts.push(tok);
                }
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_spot_fallback(raw: &str) -> Option<(ColorRgba, Option<[u8; 4]>)> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(inner_start) = lower.strip_prefix("device-cmyk(")
        && lower.ends_with(')')
    {
        let start = trimmed.len() - inner_start.len();
        if let Some(PaintColor::Cmyk { c, m, y, k, .. }) =
            parse_device_cmyk(&trimmed[start..trimmed.len() - 1])
        {
            let approx = PaintColor::cmyk(c, m, y, k).to_rgba_fallback();
            return Some((approx, Some([c, m, y, k])));
        }
        return None;
    }
    parse_css_rgba_color(trimmed).map(|rgb| (rgb, None))
}

fn parse_spot_color(inner: &str) -> Option<PaintColor> {
    let mut s = inner.trim();
    // Allow optional leading `--spot` token inside `color(--spot "Name" tint fallback)`.
    if let Some(rest) = s
        .strip_prefix("--spot")
        .or_else(|| s.strip_prefix("--SPOT"))
    {
        s = rest.trim_start();
    }
    let quote = s.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let after_open = &s[quote.len_utf8()..];
    let end_quote = after_open.find(quote)?;
    let name = after_open[..end_quote].trim();
    if name.is_empty() {
        return None;
    }
    let rest = after_open[end_quote + quote.len_utf8()..]
        .trim()
        .trim_start_matches(',')
        .trim();
    let mut tint = 255_u8;
    let mut fallback = ColorRgba::BLACK;
    let mut fallback_cmyk = None;
    if !rest.is_empty() {
        let parts = split_top_level_spot_args(rest);
        if let Some(first) = parts.first() {
            if let Some(t) = parse_unit_or_pct_u8(first) {
                tint = t;
                if let Some(fb_slice) = parts.get(1..)
                    && !fb_slice.is_empty()
                {
                    let fb_str = fb_slice.join(" ");
                    if let Some((rgb, cmyk)) = parse_spot_fallback(&fb_str) {
                        fallback = rgb;
                        fallback_cmyk = cmyk;
                    }
                }
            } else if let Some((rgb, cmyk)) = parse_spot_fallback(&parts.join(" ")) {
                fallback = rgb;
                fallback_cmyk = cmyk;
            }
        }
    }
    Some(PaintColor::Spot {
        name: name.to_owned(),
        tint,
        fallback,
        fallback_cmyk,
    })
}

/// 64-bit floating-point sRGBA `[r, g, b, a]` where `r, g, b` are in `0.0..=255.0` and `a` is
/// in `0.0..=1.0`. Shared with `svg_compat::css_vars` for lossless CSS Color 5 interpolation.
pub(crate) type RgbaF64 = [f64; 4];

fn rgba_f64_to_u8(rgba: RgbaF64) -> ColorRgba {
    ColorRgba {
        r: rgba[0].round().clamp(0.0, 255.0) as u8,
        g: rgba[1].round().clamp(0.0, 255.0) as u8,
        b: rgba[2].round().clamp(0.0, 255.0) as u8,
        a: (rgba[3].clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8,
    }
}

/// Parse `#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa` (without leading `#`) into [`RgbaF64`].
pub(crate) fn parse_hex_rgba_f64(hex: &str) -> Option<RgbaF64> {
    let b = hex.as_bytes();
    let hex_digit = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let pair = |hi: u8, lo: u8| Some((hex_digit(hi)? << 4) | hex_digit(lo)?);
    match b.len() {
        3 => Some([
            f64::from(pair(b[0], b[0])?),
            f64::from(pair(b[1], b[1])?),
            f64::from(pair(b[2], b[2])?),
            1.0,
        ]),
        4 => Some([
            f64::from(pair(b[0], b[0])?),
            f64::from(pair(b[1], b[1])?),
            f64::from(pair(b[2], b[2])?),
            f64::from(pair(b[3], b[3])?) / 255.0,
        ]),
        6 => Some([
            f64::from(pair(b[0], b[1])?),
            f64::from(pair(b[2], b[3])?),
            f64::from(pair(b[4], b[5])?),
            1.0,
        ]),
        8 => Some([
            f64::from(pair(b[0], b[1])?),
            f64::from(pair(b[2], b[3])?),
            f64::from(pair(b[4], b[5])?),
            f64::from(pair(b[6], b[7])?) / 255.0,
        ]),
        _ => None,
    }
}

fn split_top_level_slash_local(s: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'/' if depth == 0 => return (&s[..idx], Some(&s[idx + 1..])),
            _ => {}
        }
    }
    (s, None)
}

fn parse_alpha_f64(tok: &str) -> Option<f64> {
    let t = tok.trim();
    if let Some(p) = t.strip_suffix('%') {
        let v = p.trim().parse::<f64>().ok()?;
        v.is_finite().then(|| (v / 100.0).clamp(0.0, 1.0))
    } else {
        let v = t.parse::<f64>().ok()?;
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }
}

/// Parse the inner arguments of `rgb(...)` or `rgba(...)` (legacy comma or CSS Color 4 space/slash syntax).
pub(crate) fn parse_rgb_fn_f64(inner: &str) -> Option<RgbaF64> {
    let parse_ch = |tok: &str| -> Option<f64> {
        let t = tok.trim();
        if let Some(p) = t.strip_suffix('%') {
            let v = p.trim().parse::<f64>().ok()?;
            v.is_finite().then(|| (v * 2.55).clamp(0.0, 255.0))
        } else {
            let v = t.parse::<f64>().ok()?;
            v.is_finite().then(|| v.clamp(0.0, 255.0))
        }
    };
    if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let a = if parts.len() == 4 {
            parse_alpha_f64(parts[3])?
        } else {
            1.0
        };
        return Some([
            parse_ch(parts[0])?,
            parse_ch(parts[1])?,
            parse_ch(parts[2])?,
            a,
        ]);
    }
    let (channels, alpha) = split_top_level_slash_local(inner);
    let parts: Vec<&str> = channels.split_ascii_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let a = match alpha {
        Some(tok) => parse_alpha_f64(tok)?,
        None => 1.0,
    };
    Some([
        parse_ch(parts[0])?,
        parse_ch(parts[1])?,
        parse_ch(parts[2])?,
        a,
    ])
}

/// Parse the inner arguments of `hsl(...)` or `hsla(...)` (legacy comma or CSS Color 4 space/slash syntax).
pub(crate) fn parse_hsl_fn_f64(inner: &str) -> Option<RgbaF64> {
    let parse_angle = |tok: &str| -> Option<f64> {
        let t = tok.trim();
        let num = t
            .strip_suffix("deg")
            .or_else(|| t.strip_suffix("DEG"))
            .unwrap_or(t);
        let v = num.trim().parse::<f64>().ok()?;
        v.is_finite().then_some(v)
    };
    let parse_pct = |tok: &str| -> Option<f64> {
        let t = tok.trim().strip_suffix('%').unwrap_or(tok.trim());
        let v = t.trim().parse::<f64>().ok()?;
        v.is_finite().then(|| v.clamp(0.0, 100.0))
    };
    if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let a = if parts.len() == 4 {
            parse_alpha_f64(parts[3])?
        } else {
            1.0
        };
        return Some(hsl_to_rgb_f64(
            parse_angle(parts[0])?,
            parse_pct(parts[1])?,
            parse_pct(parts[2])?,
            a,
        ));
    }
    let (channels, alpha) = split_top_level_slash_local(inner);
    let parts: Vec<&str> = channels.split_ascii_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let a = match alpha {
        Some(tok) => parse_alpha_f64(tok)?,
        None => 1.0,
    };
    Some(hsl_to_rgb_f64(
        parse_angle(parts[0])?,
        parse_pct(parts[1])?,
        parse_pct(parts[2])?,
        a,
    ))
}

/// Convert [`RgbaF64`] to `(h_deg, s_pct, l_pct)`.
pub(crate) fn rgb_to_hsl_f64(rgba: RgbaF64) -> (f64, f64, f64) {
    let r = (rgba[0] / 255.0).clamp(0.0, 1.0);
    let g = (rgba[1] / 255.0).clamp(0.0, 1.0);
    let b = (rgba[2] / 255.0).clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) * 0.5;
    if d <= 1e-12 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() <= 1e-12 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= 1e-12 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    ((h * 60.0).rem_euclid(360.0), s * 100.0, l * 100.0)
}

/// Convert HSL `(h_deg, s_pct, l_pct, alpha_0_1)` to [`RgbaF64`].
pub(crate) fn hsl_to_rgb_f64(h: f64, s: f64, l: f64, a: f64) -> RgbaF64 {
    let h = h.rem_euclid(360.0) / 360.0;
    let s = (s / 100.0).clamp(0.0, 1.0);
    let l = (l / 100.0).clamp(0.0, 1.0);
    if s <= 1e-12 {
        let v = l * 255.0;
        return [v, v, v, a];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [
        hue2rgb(h + 1.0 / 3.0) * 255.0,
        hue2rgb(h) * 255.0,
        hue2rgb(h - 1.0 / 3.0) * 255.0,
        a,
    ]
}

/// Non-recursive RGBA color parser used both directly and for `spot()` fallbacks.
fn parse_css_rgba_color(raw: &str) -> Option<ColorRgba> {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex_rgba_f64(hex).map(rgba_f64_to_u8);
    }
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_rgb_fn_f64(inner).map(rgba_f64_to_u8);
    }
    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_hsl_fn_f64(inner).map(rgba_f64_to_u8);
    }
    match lower.as_str() {
        "black" => Some(ColorRgba::rgb(0, 0, 0)),
        "white" => Some(ColorRgba::rgb(255, 255, 255)),
        "red" => Some(ColorRgba::rgb(198, 40, 40)),
        "gray" | "grey" => Some(ColorRgba::rgb(102, 102, 102)),
        "blue" => Some(ColorRgba::rgb(25, 118, 210)),
        "green" => Some(ColorRgba::rgb(46, 125, 50)),
        "cyan" => Some(ColorRgba::rgb(0, 188, 212)),
        "magenta" => Some(ColorRgba::rgb(233, 30, 99)),
        "yellow" => Some(ColorRgba::rgb(255, 235, 59)),
        "transparent" => Some(ColorRgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        }),
        _ => None,
    }
}

/// Parse CSS color literals including `device-cmyk(...)`, spot colors (`color(--spot ...)` / `spot(...)`),
/// `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`, and common named colors.
pub fn parse_css_paint_color(raw: &str) -> Option<PaintColor> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();

    if let Some(inner_start) = lower.strip_prefix("device-cmyk(")
        && lower.ends_with(')')
    {
        let start = trimmed.len() - inner_start.len();
        return parse_device_cmyk(&trimmed[start..trimmed.len() - 1]);
    }
    if let Some(inner_start) = lower.strip_prefix("spot(")
        && lower.ends_with(')')
    {
        let start = trimmed.len() - inner_start.len();
        return parse_spot_color(&trimmed[start..trimmed.len() - 1]);
    }
    if let Some(inner_start) = lower.strip_prefix("color(")
        && lower.ends_with(')')
    {
        let start = trimmed.len() - inner_start.len();
        let inner = trimmed[start..trimmed.len() - 1].trim();
        let inner_lower = inner.to_ascii_lowercase();
        if inner_lower.starts_with("--spot") {
            return parse_spot_color(inner);
        }
    }
    parse_css_rgba_color(trimmed).map(PaintColor::Rgba)
}

/// Parse common CSS color literals (`#rgb`, `#rrggbb`, `rgb(r, g, b)`, and basic named colors).
pub fn parse_css_color(raw: &str) -> Option<ColorRgba> {
    parse_css_paint_color(raw).map(|p| p.to_rgba_fallback())
}
