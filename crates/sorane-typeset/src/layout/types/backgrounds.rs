// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS background layers, linear/radial/repeating gradients, and SVG background sizing.

use super::*;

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
