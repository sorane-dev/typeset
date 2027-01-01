// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;

pub(in crate::layout) fn find_matching_paren(s: &str, open_paren_idx: usize) -> Option<usize> {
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
pub(in crate::layout) fn emit_css_background_image_in_box(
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
    const MAX_BACKGROUND_LAYERS: usize = 8;
    let mut layers = split_top_level_commas(raw.trim());
    layers.truncate(MAX_BACKGROUND_LAYERS);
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

pub(in crate::layout) fn emit_single_background_layer(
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

pub(in crate::layout) fn parse_svg_viewbox_or_dims(svg_bytes: &[u8]) -> Option<(f32, f32)> {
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
        if nums.len() == 4
            && nums[2].is_finite()
            && nums[3].is_finite()
            && nums[2] > 0.0
            && nums[3] > 0.0
        {
            return Some((nums[2], nums[3]));
        }
    }
    None
}

pub(in crate::layout) fn parse_gradient_angle_rad(token: &str, w: f32, h: f32) -> Option<f32> {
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

pub(in crate::layout) fn parse_gradient_stop_offset(tok: &str, grad_len: f32) -> Option<f32> {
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

pub(in crate::layout) fn parse_gradient_stops(
    parts: &[&str],
    grad_len: f32,
    repeating: bool,
) -> Vec<GradientStop> {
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

pub(in crate::layout) fn emit_linear_gradient(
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

pub(in crate::layout) fn parse_pos_coord(
    tok: &str,
    origin: f32,
    extent: f32,
    is_x: bool,
) -> Option<f32> {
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

pub(in crate::layout) fn emit_radial_gradient(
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
pub(in crate::layout) struct ParsedBoxShadow {
    inset: bool,
    offset_x: f32,
    offset_y: f32,
    blur: f32,
    spread: f32,
    color: PaintColor,
}

pub(in crate::layout) fn tokenize_css_top_level(raw: &str) -> Vec<&str> {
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

pub(in crate::layout) fn parse_box_shadows(raw: &str, fs: f32) -> Vec<ParsedBoxShadow> {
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

pub(in crate::layout) fn with_scaled_alpha(paint: &PaintColor, scale: f32) -> PaintColor {
    let mut cloned = paint.clone();
    scale_paint_alpha(&mut cloned, scale.clamp(0.0, 1.0));
    cloned
}

/// Emit deterministic vector outer drop shadows from CSS `box-shadow` before the box background.
pub(in crate::layout) fn emit_box_drop_shadows(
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
pub(in crate::layout) fn emit_box_inset_shadows(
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

pub(in crate::layout) fn mat_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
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

pub(in crate::layout) fn parse_css_angle_rad(raw: &str) -> Option<f32> {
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
pub(in crate::layout) fn parse_css_transform_matrix(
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

pub(in crate::layout) fn push_ellipse_path_commands(
    out: &mut Vec<PathCommand>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
) {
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

pub(in crate::layout) fn push_rounded_rect_path_commands(
    out: &mut Vec<PathCommand>,
    rect: RectPt,
    radius_pt: f32,
) {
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

pub(in crate::layout) fn parse_clip_position(tokens: &[&str], rect: RectPt) -> (f32, f32) {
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
pub(in crate::layout) fn parse_css_clip_path(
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
pub(in crate::layout) struct ParsedTextShadow {
    offset_x: f32,
    offset_y: f32,
    blur: f32,
    color: PaintColor,
}

pub(in crate::layout) fn parse_text_shadows(
    raw: &str,
    fs: f32,
    default_color: &PaintColor,
) -> Vec<ParsedTextShadow> {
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
pub(in crate::layout) const MAX_DATA_URI_BASE64_LEN: usize = (MAX_DATA_URI_IMAGE_BYTES / 3 + 2) * 4;

/// Decoded payload from an inline `data:` image URI.
pub(crate) enum DecodedImageData {
    Svg(Vec<u8>),
    Raster(Vec<u8>, ImageFormat),
}

pub(in crate::layout) fn decode_bounded_base64(raw: &str) -> Option<Vec<u8>> {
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
        let bytes = if let Some(b64) = rest
            .strip_prefix(";base64,")
            .or_else(|| rest.strip_prefix(";charset=utf-8;base64,"))
        {
            decode_bounded_base64(b64)?
        } else {
            let (_, body) = rest.split_once(',')?;
            if body.len() > crate::svg_compat::MAX_SVG_BYTES * 3 {
                return None;
            }
            let mut bytes = Vec::with_capacity(body.len().min(crate::svg_compat::MAX_SVG_BYTES));
            let raw = body.as_bytes();
            let mut i = 0;
            while i < raw.len() {
                if bytes.len() >= crate::svg_compat::MAX_SVG_BYTES {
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
            bytes
        };
        if bytes.len() > crate::svg_compat::MAX_SVG_BYTES
            || bytes.starts_with(&[0x1f, 0x8b])
            || std::str::from_utf8(&bytes).is_err()
        {
            return None;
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
    let (w, h) = detect_raster_dimensions(&data, format)?;
    if !crate::svg_compat::validate_raster_dimensions(w, h) {
        return None;
    }
    Some(DecodedImageData::Raster(data, format))
}

/// Resolve a CSS `line-height` string into a multiplier relative to `font_size_pt`.
pub(in crate::layout) fn resolve_line_height_mult(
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
pub(in crate::layout) fn emit_math_box(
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
pub(in crate::layout) fn push_decorated_run(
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

pub(in crate::layout) fn push_decorated_run_inner(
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
pub(in crate::layout) fn detect_raster_dimensions(
    data: &[u8],
    format: ImageFormat,
) -> Option<(u32, u32)> {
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
pub(in crate::layout) type SvgFontDb = std::sync::Arc<usvg::fontdb::Database>;

/// Shared SVG font database handle (`()` when built without the `svg` feature).
#[cfg(not(feature = "svg"))]
pub(in crate::layout) type SvgFontDb = ();

/// Measure intrinsic `(width, height)` of an SVG document in `pt`.
#[cfg(feature = "svg")]
pub(in crate::layout) fn measure_svg_intrinsic_size(
    bytes: &[u8],
    fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    crate::svg_compat::parse_hardened_svg_tree(bytes, fontdb.clone())
        .map(|t| (t.size().width().max(1.0), t.size().height().max(1.0)))
        .unwrap_or(fallback)
}

/// Measure intrinsic `(width, height)` of an SVG document in `pt` (no-`svg` fallback).
#[cfg(not(feature = "svg"))]
pub(in crate::layout) fn measure_svg_intrinsic_size(
    _bytes: &[u8],
    _fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    fallback
}
