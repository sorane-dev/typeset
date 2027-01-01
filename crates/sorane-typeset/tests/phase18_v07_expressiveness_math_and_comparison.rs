// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 18 (v0.7.0) integration tests:
//! - WS1: `border-style` (`dashed`/`dotted`/`double`), per-corner `border-radius`,
//!   `background-image` (`linear-gradient(...)` & `url(data:...)`)
//! - WS2: `float: left | right` wraparound + `clear`, `position: relative | absolute`,
//!   `column-fill: balance`
//! - WS3: OpenType `MathKern` staircase script kerning, `<mlabeledtr>` flush-right/left
//!   equation numbering, automatic multi-line display math breaking at operators
//! - WS4: Vertical comparison table (`sorane-vertical-comparison`) with images/SVG,
//!   nested tables, and footnotes without falling back to horizontal layout

use std::fs;

use base64::Engine as _;
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, PathCommand, SemanticTag},
    math::{
        MathEnv, MathKernCorner, MathPrimitive, OpenTypeMathTable, layout_math,
        layout_math_display, parse_mathml_xml,
    },
    pdf::PdfOptions,
    render_html_to_pdf,
};

const DEJAVU_SANS: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
const DEJAVU_BOLD: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";
const DEJAVU_SERIF: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf";
const DEJAVU_MONO: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf";
const IPA_GOTHIC: &str = "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf";

fn load_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    bundle
        .add_font(FontRole::Regular, fs::read(DEJAVU_SANS).unwrap(), 0)
        .unwrap();
    bundle
        .add_font(FontRole::Bold, fs::read(DEJAVU_BOLD).unwrap(), 0)
        .unwrap();
    bundle
        .add_font(FontRole::Mono, fs::read(DEJAVU_MONO).unwrap(), 0)
        .unwrap();
    bundle
        .add_font(FontRole::CjkFallback, fs::read(IPA_GOTHIC).unwrap(), 0)
        .unwrap();
    bundle
        .add_named_font(
            "DejaVu Serif",
            400,
            false,
            fs::read(DEJAVU_SERIF).unwrap(),
            0,
        )
        .unwrap();
    bundle
}

/// Minimal valid 1x1 red PNG as base64 data URI.
const TINY_PNG_DATA_URI: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn patch_sfnt_table(font: &[u8], target_tag: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let sfnt_version = u32::from_be_bytes([font[0], font[1], font[2], font[3]]);
    let num_tables = u16::from_be_bytes([font[4], font[5]]) as usize;

    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(num_tables + 1);
    let mut replaced = false;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag = [font[rec], font[rec + 1], font[rec + 2], font[rec + 3]];
        let offset =
            u32::from_be_bytes([font[rec + 8], font[rec + 9], font[rec + 10], font[rec + 11]])
                as usize;
        let length = u32::from_be_bytes([
            font[rec + 12],
            font[rec + 13],
            font[rec + 14],
            font[rec + 15],
        ]) as usize;
        if tag == target_tag {
            tables.push((tag, payload.to_vec()));
            replaced = true;
        } else {
            tables.push((tag, font[offset..offset + length].to_vec()));
        }
    }
    if !replaced {
        tables.push((target_tag, payload.to_vec()));
    }
    tables.sort_by_key(|(tag, _)| *tag);

    let nt = tables.len() as u16;
    let mut entry_selector = 0u16;
    let mut search_range = 16u16;
    while search_range * 2 <= nt * 16 {
        search_range *= 2;
        entry_selector += 1;
    }
    let range_shift = nt * 16 - search_range;

    let mut out = Vec::with_capacity(font.len() + payload.len() + 64);
    out.extend_from_slice(&sfnt_version.to_be_bytes());
    out.extend_from_slice(&nt.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let dir_start = out.len();
    out.resize(dir_start + tables.len() * 16, 0);

    for (i, (tag, data)) in tables.iter().enumerate() {
        let off = out.len() as u32;
        let len = data.len() as u32;
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let mut csum = 0u32;
        let padded_len = (len as usize).div_ceil(4) * 4;
        for chunk in out[off as usize..off as usize + padded_len]
            .as_chunks::<4>()
            .0
        {
            csum = csum.wrapping_add(u32::from_be_bytes(*chunk));
        }
        let rec = dir_start + i * 16;
        out[rec..rec + 4].copy_from_slice(tag);
        out[rec + 4..rec + 8].copy_from_slice(&csum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&off.to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&len.to_be_bytes());
    }
    out
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn push_i16(buf: &mut Vec<u8>, v: i16) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn push_math_val(buf: &mut Vec<u8>, v: i16) {
    push_i16(buf, v);
    push_u16(buf, 0);
}

/// Build a valid OpenType `MATH` v1.0 table containing a `MathKernInfoTable` entry for `gid`
/// whose `bottomRight` corner has a staircase kern:
/// - `kern = -350` design units for height `< 450` design units
/// - `kern = 0` design units for height `>= 450` design units
fn build_math_kern_table(gid: u16, upem: i16) -> Vec<u8> {
    let header_len = 10u16;
    let constants_len = 214u16;
    let const_off = header_len;
    let glyph_info_off = const_off + constants_len;

    // MathGlyphInfo (8 bytes) -> mathKernInfoOffset = 8
    let mut gi = Vec::new();
    push_u16(&mut gi, 0); // italicsCorrectionInfo
    push_u16(&mut gi, 0); // topAccentAttachment
    push_u16(&mut gi, 0); // extendedShapeCoverage
    push_u16(&mut gi, 8); // mathKernInfoOffset

    // MathKernInfoTable starts at gi_rel = 8:
    // +0: coverageOffset (u16) = 12 (after header 4 + 1 record 8)
    // +2: mathKernCount (u16) = 1
    // +4: MathKernInfoRecord (8 bytes: topRight, topLeft, bottomRight, bottomLeft)
    // +12: Coverage format 1 (6 bytes: format=1, count=1, gid)
    // +18: MathKernTable for bottomRight (2 + 4*1 + 4*2 = 14 bytes)
    push_u16(&mut gi, 12); // coverageOffset relative to MathKernInfoTable
    push_u16(&mut gi, 1); // mathKernCount
    push_u16(&mut gi, 0); // topRight
    push_u16(&mut gi, 0); // topLeft
    push_u16(&mut gi, 18); // bottomRight -> offset 18 relative to MathKernInfoTable
    push_u16(&mut gi, 0); // bottomLeft

    // Coverage format 1
    push_u16(&mut gi, 1);
    push_u16(&mut gi, 1);
    push_u16(&mut gi, gid);

    // MathKernTable (heightCount = 1)
    let threshold = ((upem as f32) * 0.45).round() as i16;
    let tuck = -((upem as f32) * 0.35).round() as i16;
    push_u16(&mut gi, 1); // heightCount
    push_math_val(&mut gi, threshold); // correctionHeight[0]
    push_math_val(&mut gi, tuck); // kernValue[0] (height < 0.45em)
    push_math_val(&mut gi, 0); // kernValue[1] (height >= 0.45em)

    let mut tbl = Vec::new();
    push_u16(&mut tbl, 1); // major
    push_u16(&mut tbl, 0); // minor
    push_u16(&mut tbl, const_off);
    push_u16(&mut tbl, glyph_info_off);
    push_u16(&mut tbl, 0); // variants

    let c_start = tbl.len();
    tbl.resize(c_start + constants_len as usize, 0);
    let set_i16 = |b: &mut Vec<u8>, rel: usize, v: i16| {
        b[c_start + rel..c_start + rel + 2].copy_from_slice(&v.to_be_bytes());
    };
    set_i16(&mut tbl, 0, 75); // scriptPercentScaleDown
    set_i16(&mut tbl, 2, 60); // scriptScriptPercentScaleDown
    set_i16(&mut tbl, 16, (upem as f32 * 0.25) as i16); // axisHeight
    set_i16(&mut tbl, 40, (upem as f32 * 0.22) as i16); // subscriptShiftDown
    set_i16(&mut tbl, 44, (upem as f32 * 0.40) as i16); // subscriptTopMax
    set_i16(&mut tbl, 52, (upem as f32 * 0.45) as i16); // superscriptShiftUp
    set_i16(&mut tbl, 72, (upem as f32 * 0.05) as i16); // spaceAfterScript

    tbl.extend_from_slice(&gi);
    tbl
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn v07_border_styles_per_corner_radius_and_background_images() {
    let fonts = load_fonts();
    let bg_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#eef2ff"/><circle cx="20" cy="20" r="10" fill="#6366f1"/></svg>"##;
    let bg_svg_b64 = base64::engine::general_purpose::STANDARD.encode(bg_svg.as_bytes());

    let html = format!(
        r##"<!doctype html>
<html>
<head>
<style>
@page {{ size: A4; margin: 20mm; }}
.dashed-box {{ border: 2pt dashed #334155; padding: 8pt; margin-bottom: 10pt; }}
.dotted-box {{ border: 2pt dotted #0f766e; padding: 8pt; margin-bottom: 10pt; }}
.double-box {{ border: 3pt double #7c2d12; padding: 8pt; margin-bottom: 10pt; }}
.per-corner {{
    border: 1.5pt solid #1d4ed8;
    border-radius: 14pt 2pt 14pt 2pt;
    background-color: #eff6ff;
    padding: 10pt;
    margin-bottom: 10pt;
}}
.grad-box {{
    background-image: linear-gradient(90deg, #dbeafe, #fef3c7);
    padding: 10pt;
    margin-bottom: 10pt;
}}
.svg-bg-box {{
    background-image: url("data:image/svg+xml;base64,{bg_svg_b64}");
    padding: 10pt;
}}
</style>
</head>
<body>
  <div class="dashed-box"><p>Dashed border box</p></div>
  <div class="dotted-box"><p>Dotted border box</p></div>
  <div class="double-box"><p>Double border box</p></div>
  <div class="per-corner"><p>Per-corner rounded box</p></div>
  <div class="grad-box"><p>Linear gradient banner</p></div>
  <div class="svg-bg-box"><p>SVG background box</p></div>
</body>
</html>"##
    );

    let (tree1, pdf1) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree2, pdf2) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "WS1 chrome PDF must be byte-identical");

    let items = &tree1.pages[0].items;

    // Dashed + dotted + double borders must emit many individual stroked line segments.
    let line_count = items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::Line { .. }))
        .count();
    assert!(
        line_count >= 25,
        "expected >= 25 styled border segments (dashed/dotted/double), got {line_count}"
    );

    // Per-corner border-radius must emit a DrawItem::Path with cubic Bezier curves.
    let has_rounded_path = items.iter().any(|i| {
        matches!(
            &i.item,
            DrawItem::Path { commands, .. }
                if commands.iter().any(|c| matches!(c, PathCommand::CubicTo { .. }))
        )
    });
    assert!(
        has_rounded_path,
        "per-corner border-radius must emit a cubic Bezier DrawItem::Path"
    );

    // Linear gradient must emit a native PDF LinearGradient shading with >= 2 stops.
    let has_linear_gradient = items.iter().any(|i| {
        matches!(
            &i.item,
            DrawItem::LinearGradient { stops, .. } if stops.len() >= 2
        )
    });
    assert!(
        has_linear_gradient,
        "linear-gradient must emit DrawItem::LinearGradient with >= 2 stops"
    );

    // Data-URI SVG background must emit a DrawItem::Svg.
    let has_svg_bg = items.iter().any(|i| matches!(i.item, DrawItem::Svg { .. }));
    assert!(
        has_svg_bg,
        "background-image data:image/svg+xml must emit DrawItem::Svg"
    );
}

#[test]
fn v07_inline_floats_clear_and_positioning() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html>
<head>
<style>
@page { size: A4; margin: 20mm; }
body { font-size: 10pt; line-height: 1.4; }
.fleft {
    float: left;
    width: 110pt;
    padding: 6pt;
    margin-right: 10pt;
    margin-bottom: 6pt;
    border: 1pt solid #64748b;
    background-color: #f1f5f9;
}
.cleared { clear: both; margin-top: 4pt; }
.rel-box { position: relative; top: 10pt; left: 18pt; }
.abs-badge {
    position: absolute;
    top: 6pt;
    right: 6pt;
    width: 72pt;
    padding: 4pt;
    background-color: #fef08a;
}
</style>
</head>
<body>
  <div class="abs-badge"><p>ABS_BADGE</p></div>
  <div class="fleft"><p>FLOAT_BOX</p><p>Line two</p></div>
  <p>WRAP_START Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega WRAP_END.</p>
  <p class="cleared">CLEARED_PARA</p>
  <p class="rel-box">REL_SHIFTED</p>
  <p>AFTER_REL</p>
</body>
</html>"#;

    let (tree1, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree2, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "WS2 float/position PDF must be byte-identical");

    let items = &tree1.pages[0].items;
    let find_text = |needle: &str| -> (f32, f32) {
        items
            .iter()
            .find_map(|i| match &i.item {
                DrawItem::TextRun {
                    x,
                    baseline_y,
                    text,
                    ..
                } if text.contains(needle) => Some((*x, *baseline_y)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing text containing {needle:?}"))
    };

    let (float_x, float_y) = find_text("FLOAT_BOX");
    let (wrap_start_x, _wrap_start_y) = find_text("WRAP_START");
    let (wrap_end_x, _wrap_end_y) = find_text("WRAP_END");
    let (cleared_x, cleared_y) = find_text("CLEARED_PARA");
    let (rel_x, rel_y) = find_text("REL_SHIFTED");
    let (after_rel_x, after_rel_y) = find_text("AFTER_REL");
    let (abs_x, _abs_y) = find_text("ABS_BADGE");

    // First line beside float: left must be indented past the 110pt float box.
    assert!(
        wrap_start_x > float_x + 100.0,
        "WRAP_START x ({wrap_start_x}) should be shifted right of float ({float_x})"
    );
    // Final line below float returns to left margin (or close to cleared_x).
    assert!(
        wrap_end_x < wrap_start_x - 40.0 || cleared_y > float_y + 20.0,
        "paragraph should wrap around float (wrap_start_x={wrap_start_x}, wrap_end_x={wrap_end_x}, cleared_y={cleared_y}, float_y={float_y})"
    );
    // Cleared paragraph starts back at normal left margin and below the float.
    assert!(
        (cleared_x - after_rel_x).abs() < 2.0,
        "CLEARED_PARA x ({cleared_x}) should align with normal left margin ({after_rel_x})"
    );
    assert!(
        cleared_y > float_y + 24.0,
        "CLEARED_PARA y ({cleared_y}) must clear below float ({float_y})"
    );
    // position: relative shifts visually by +18pt horizontally without shifting AFTER_REL.
    assert!(
        rel_x > after_rel_x + 14.0,
        "REL_SHIFTED x ({rel_x}) should be shifted right by ~18pt vs AFTER_REL ({after_rel_x})"
    );
    assert!(
        (rel_y - cleared_y) > (after_rel_y - rel_y) + 12.0,
        "position: relative top:10pt should widen gap above REL_SHIFTED and narrow gap below without moving AFTER_REL (cleared_y={cleared_y}, rel_y={rel_y}, after_rel_y={after_rel_y})"
    );
    // position: absolute with right: 6pt lands near the right edge of the page.
    assert!(
        abs_x > 400.0,
        "ABS_BADGE x ({abs_x}) should be positioned near the right edge"
    );
}

#[test]
fn v07_balanced_multicolumn_equalizes_column_heights() {
    let fonts = load_fonts();
    let body_paras = (1..=6)
        .map(|i| {
            format!(
                "<p>Paragraph {i}: Balanced multi-column typography distributes content evenly across available columns so pages end cleanly.</p>"
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let make_html = |fill: &str| {
        format!(
            r#"<!doctype html>
<html>
<head>
<style>
@page {{ size: A4; margin: 20mm; }}
body {{ font-size: 10pt; line-height: 1.4; }}
.cols {{ column-count: 2; column-gap: 16pt; column-fill: {fill}; }}
</style>
</head>
<body><div class="cols">{body_paras}</div></body>
</html>"#
        )
    };

    let (auto_tree, _) =
        render_html_to_pdf(&make_html("auto"), &[], &fonts, &PdfOptions::default()).unwrap();
    let (bal_tree, bal_pdf1) =
        render_html_to_pdf(&make_html("balance"), &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, bal_pdf2) =
        render_html_to_pdf(&make_html("balance"), &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        bal_pdf1, bal_pdf2,
        "balanced multicolumn must be deterministic"
    );

    let max_y = |tree: &sorane_typeset::layout::FragmentTree| -> f32 {
        tree.pages[0]
            .items
            .iter()
            .filter_map(|i| match &i.item {
                DrawItem::TextRun { baseline_y, .. } => Some(*baseline_y),
                _ => None,
            })
            .fold(0.0_f32, f32::max)
    };
    let bal_col2_count = bal_tree.pages[0]
        .items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::TextRun { x, .. } if x > 280.0))
        .count();

    assert!(
        bal_col2_count >= 4,
        "column-fill: balance must populate the second column, got {bal_col2_count} runs"
    );
    assert!(
        max_y(&bal_tree) < max_y(&auto_tree) - 40.0,
        "balanced columns max_y ({}) must be substantially shorter than auto ({})",
        max_y(&bal_tree),
        max_y(&auto_tree)
    );
}

#[test]
fn v07_opentype_math_kern_staircase_and_script_tucking() {
    let serif_bytes = fs::read(DEJAVU_SERIF).unwrap();
    let mut base_bundle = FontBundle::new();
    let base_fid = base_bundle
        .add_font(FontRole::Regular, serif_bytes.clone(), 0)
        .unwrap();

    // Find glyph ID for 'T' and font UPEM.
    let t_gid = base_bundle
        .glyph_id_for_char(base_fid, 'T')
        .expect("DejaVuSerif must map 'T'");
    let upem = 2048i16; // DejaVuSerif unitsPerEm = 2048

    let math_tbl_bytes = build_math_kern_table(t_gid, upem);
    let patched_bytes = patch_sfnt_table(&serif_bytes, *b"MATH", &math_tbl_bytes);

    let mut patched_bundle = FontBundle::new();
    let patched_fid = patched_bundle
        .add_font(FontRole::Regular, patched_bytes, 0)
        .unwrap();

    let parsed = OpenTypeMathTable::from_font(&patched_bundle, patched_fid)
        .expect("patched MATH table must parse");
    let low_k = parsed
        .math_kern_em(t_gid, MathKernCorner::BottomRight, 0.15)
        .expect("bottomRight kern must exist");
    let high_k = parsed
        .math_kern_em(t_gid, MathKernCorner::BottomRight, 0.70)
        .expect("bottomRight kern must exist");
    assert!(
        low_k < -0.25,
        "staircase kern below 0.45em should be strongly negative (~ -0.35em), got {low_k}"
    );
    assert!(
        high_k.abs() < 0.01,
        "staircase kern above 0.45em should be 0.0, got {high_k}"
    );

    let node = parse_mathml_xml("<math><msub><mi>T</mi><mi>i</mi></msub></math>").unwrap();
    let env = MathEnv {
        base_font_size_pt: 14.0,
        display_style: true,
        ..Default::default()
    };
    let base_box = layout_math(&node, &env, &base_bundle);
    let patched_box = layout_math(&node, &env, &patched_bundle);

    let sub_x = |b: &sorane_typeset::math::MathBox| -> f32 {
        b.primitives
            .iter()
            .find_map(|p| match p {
                MathPrimitive::TextRun { x, text, .. } if text == "i" => Some(*x),
                _ => None,
            })
            .expect("subscript 'i' run must exist")
    };
    let bx = sub_x(&base_box);
    let px = sub_x(&patched_box);
    assert!(
        px < bx - 1.5,
        "MathKern bottomRight must tuck subscript 'i' left under 'T': patched_x={px}, base_x={bx}"
    );
}

#[test]
fn v07_mathml_mlabeledtr_numbering_and_display_line_breaking() {
    let fonts = load_fonts();
    let env = MathEnv {
        base_font_size_pt: 11.0,
        display_style: true,
        ..Default::default()
    };

    // 1. <mlabeledtr> flush-right numbering.
    let labeled_right = parse_mathml_xml(
        r#"<math display="block"><mtable><mlabeledtr><mtd><mtext>(1)</mtext></mtd><mtd><mi>E</mi><mo>=</mo><mi>m</mi><msup><mi>c</mi><mn>2</mn></msup></mtd></mlabeledtr></mtable></math>"#,
    )
    .unwrap();
    let mb_r = layout_math_display(&labeled_right, &env, 360.0, &fonts);
    let (lbl_x, lbl_y) = mb_r
        .primitives
        .iter()
        .find_map(|p| match p {
            MathPrimitive::TextRun {
                x,
                baseline_y,
                text,
                ..
            } if text.contains("(1)") => Some((*x, *baseline_y)),
            _ => None,
        })
        .expect("(1) label run must exist");
    let (eq_x, eq_y) = mb_r
        .primitives
        .iter()
        .find_map(|p| match p {
            MathPrimitive::TextRun {
                x,
                baseline_y,
                text,
                ..
            } if text == "E" => Some((*x, *baseline_y)),
            _ => None,
        })
        .expect("equation run 'E' must exist");
    assert!(
        lbl_x > 320.0,
        "mlabeledtr label '(1)' must be flush-right near 360pt, got x={lbl_x}"
    );
    assert!(
        eq_x > 110.0 && eq_x < 240.0,
        "equation should be centered inside 360pt, got x={eq_x}"
    );
    assert!(
        (lbl_y - eq_y).abs() < 1.0,
        "label baseline ({lbl_y}) must match equation baseline ({eq_y})"
    );

    // 2. <mlabeledtr> with side="left".
    let labeled_left = parse_mathml_xml(
        r#"<math display="block"><mtable side="left"><mlabeledtr><mtd><mtext>(2)</mtext></mtd><mtd><mi>a</mi><mo>+</mo><mi>b</mi></mtd></mlabeledtr></mtable></math>"#,
    )
    .unwrap();
    let mb_l = layout_math_display(&labeled_left, &env, 360.0, &fonts);
    let left_lbl_x = mb_l
        .primitives
        .iter()
        .find_map(|p| match p {
            MathPrimitive::TextRun { x, text, .. } if text.contains("(2)") => Some(*x),
            _ => None,
        })
        .expect("(2) label run must exist");
    assert!(
        left_lbl_x < 5.0,
        "side='left' mlabeledtr label must be flush-left, got x={left_lbl_x}"
    );

    // 3. Automatic multi-line display math breaking at operators.
    let mut terms = String::from("<math display=\"block\"><mrow>");
    for i in 1..=12 {
        if i > 1 {
            terms.push_str("<mo>+</mo>");
        }
        terms.push_str(&format!("<msub><mi>x</mi><mn>{i}</mn></msub>"));
    }
    terms.push_str("<mo>=</mo><msub><mi>y</mi><mn>0</mn></msub></mrow></math>");
    let long_node = parse_mathml_xml(&terms).unwrap();
    let multi = layout_math_display(&long_node, &env, 180.0, &fonts);

    let mut distinct_ys: Vec<i32> = multi
        .primitives
        .iter()
        .filter_map(|p| match p {
            MathPrimitive::TextRun {
                baseline_y,
                font_size_pt,
                ..
            } if *font_size_pt >= 9.5 => Some((*baseline_y * 2.0).round() as i32),
            _ => None,
        })
        .collect();
    distinct_ys.sort_unstable();
    distinct_ys.dedup();
    assert!(
        distinct_ys.len() >= 2,
        "long display equation must automatically break across >= 2 lines, got baselines={distinct_ys:?}"
    );
    assert!(
        multi.width_pt <= 185.0,
        "broken display equation should fit within max_width=180pt, got {}",
        multi.width_pt
    );

    // End-to-end HTML -> PDF determinism check for display math breaking + mlabeledtr.
    let html = format!(
        r#"<!doctype html><html><head><style>@page {{ size: A5; margin: 20mm; }}</style></head><body>
        {terms}
        <math display="block"><mtable><mlabeledtr><mtd><mtext>(1)</mtext></mtd><mtd><mi>E</mi><mo>=</mo><mi>m</mi><msup><mi>c</mi><mn>2</mn></msup></mtd></mlabeledtr></mtable></math>
        </body></html>"#
    );
    let (_t1, pdf1) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_t2, pdf2) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "WS3 MathML PDF must be byte-identical");
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn v07_vertical_comparison_with_image_nested_table_and_footnote() {
    let fonts = load_fonts();
    let html = format!(
        r##"<!doctype html>
<html lang="ja">
<head>
<style>
@page {{ size: A4; margin: 20mm; }}
html, body {{ writing-mode: vertical-rl; font-size: 10pt; line-height: 1.6; }}
.fn {{ float: footnote; }}
</style>
</head>
<body>
<table class="sorane-vertical-comparison">
  <tr><th>改正後</th><th>改正前</th></tr>
  <tr>
    <td>
      <p>第一条の改正本文<span class="fn">新旧対照表のセル内脚注テキスト</span>である。</p>
      <svg xmlns="http://www.w3.org/2000/svg" width="50" height="30"><rect width="50" height="30" fill="#cbd5e1"/></svg>
    </td>
    <td>
      <p>第一条の現行本文である。</p>
      <img src="{TINY_PNG_DATA_URI}" alt="diagram" />
    </td>
  </tr>
  <tr>
    <td>
      <table>
        <tr><th>区分</th><th>基準</th></tr>
        <tr><td>甲</td><td>百点</td></tr>
      </table>
    </td>
    <td>
      <p>現行は表なし。</p>
    </td>
  </tr>
</table>
</body>
</html>"##
    );

    let (tree1, pdf1) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree2, pdf2) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        pdf1, pdf2,
        "WS4 vertical comparison PDF must be byte-identical"
    );

    let has_fallback = tree1
        .diagnostics
        .iter()
        .any(|d| d.code == "vertical-comparison-fallback");
    assert!(
        !has_fallback,
        "vertical comparison with SVG, raster image, nested table, and footnote must NOT fall back; diagnostics={:?}",
        tree1.diagnostics
    );

    let all_items: Vec<_> = tree1.pages.iter().flat_map(|p| &p.items).collect();
    assert!(
        all_items
            .iter()
            .any(|i| matches!(i.item, DrawItem::Svg { .. })),
        "embedded SVG inside vertical comparison cell must be rendered"
    );
    assert!(
        all_items
            .iter()
            .any(|i| matches!(i.item, DrawItem::RasterImage { .. })),
        "embedded raster image inside vertical comparison cell must be rendered"
    );
    assert!(
        all_items
            .iter()
            .any(|i| matches!(i.tag, SemanticTag::TableHeaderCell)),
        "nested table header cell inside vertical comparison must be rendered"
    );
    assert!(
        all_items.iter().any(|i| {
            matches!(&i.item, DrawItem::TextRun { text, .. } if text.contains("セル内脚注"))
        }),
        "footnote emitted from vertical comparison cell must appear in the footnote area"
    );
}
