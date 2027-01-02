// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS `box-shadow`, 2D `transform`, `clip-path`, and `text-shadow` parsing and emission.

use super::*;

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
    pub(super) offset_x: f32,
    pub(super) offset_y: f32,
    pub(super) blur: f32,
    pub(super) color: PaintColor,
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
