// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for Step 2 typesetting expressiveness & DTP proofing:
//! 1. CSS Baseline Grid / Line Grid alignment (`line-grid`, `line-snap`, `--sorane-baseline-grid`)
//! 2. Expanded layout diagnostics (`horizontal-line-overflow`, `page-content-overflow`,
//!    `loose-justified-line`) & non-destructive DTP visual debug overlay (`debug_overlay` / `PF-10`)
//! 3. Native CMYK `linear-gradient()`, `radial-gradient()`, `repeating-linear-gradient()`,
//!    and `repeating-radial-gradient()` passing strict PDF/X-4 with zero `PF-04` RGB warnings
//! 4. CSS `box-shadow` (drop, blur, inset), 2D `transform` + `transform-origin` (including 2-up
//!    imposition matrix conjugation), `overflow: hidden | clip`, and `word-spacing`.

use std::{fs, sync::Arc};

use hayro::hayro_syntax::Pdf;
use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::PaintColor,
    layout::{
        BindingSide, DrawItem, ImpositionMode, ImpositionOptions, SemanticTag,
        impose_fragment_tree, paginate_document,
    },
    pdf::{
        PdfMetadata, PdfOptions, PdfStandard, PreflightSeverity, PrepressOptions,
        audit_pdfx4_bytes, preflight_pdf,
    },
    prepare_document, render_html_to_pdf_with_prepress,
};

fn load_test_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    for (role, path) in [
        (
            FontRole::Regular,
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ),
        (
            FontRole::Bold,
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ),
        (
            FontRole::Mono,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ),
        (
            FontRole::CjkFallback,
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        ),
    ] {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed reading font {path}: {e}"));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

fn make_minimal_cmyk_icc() -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = 2;
    icc[9] = 1 << 4;
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

#[test]
fn baseline_grid_aligns_paragraphs_across_headings_and_columns() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A4; margin: 20mm; }
  body {
    font-size: 10pt;
    line-height: 16pt;
    line-grid: create;
    line-snap: baseline;
  }
  h1 {
    font-size: 20pt;
    line-height: 24pt;
    line-snap: contain;
    margin: 0 0 7pt 0;
  }
  .free-callout {
    padding: 5pt 8pt;
    margin: 5pt 0 9pt 0;
    background: #f4f6fa;
    line-snap: none;
  }
  .cols {
    column-count: 2;
    column-gap: 16pt;
  }
  p { margin: 0 0 6pt 0; }
</style>
</head>
<body>
  <h1>Baseline Grid Title</h1>
  <div class="free-callout"><p>Unsnapped callout with irregular height and margins.</p></div>
  <p class="body-a">First body line after irregular callout must re-register strictly on the 16pt baseline grid.</p>
  <p class="body-b">Second body paragraph line continues locking onto exact 16pt multiples across the page.</p>
  <div class="cols">
    <p>Left column text one. Left column text two. Left column text three. Left column text four. Left column text five.</p>
    <p>Right column text one. Right column text two. Right column text three. Right column text four. Right column text five.</p>
  </div>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate baseline grid document");
    assert_eq!(tree.pages.len(), 1);
    let page = &tree.pages[0];
    let pitch = page
        .baseline_grid_pt
        .expect("page should record active 16pt baseline_grid_pt");
    assert!(
        (pitch - 16.0).abs() < 0.05,
        "expected 16pt pitch, got {pitch}"
    );

    let origin_y = page.margin_pt.top;
    let first_base = origin_y + pitch * 0.75;

    let mut snapped_baselines = Vec::new();
    for item in &page.items {
        if let DrawItem::TextRun {
            baseline_y, text, ..
        } = &item.item
            && matches!(item.tag, SemanticTag::Paragraph)
            && !text.contains("Unsnapped callout")
        {
            snapped_baselines.push((*baseline_y, text.clone()));
        }
    }
    assert!(
        snapped_baselines.len() >= 4,
        "expected >= 4 snapped paragraph lines, got {}",
        snapped_baselines.len()
    );
    for (by, text) in &snapped_baselines {
        let k = (by - first_base) / pitch;
        let err = (k - k.round()).abs() * pitch;
        assert!(
            err < 0.1,
            "paragraph line {text:?} baseline {by:.2}pt not aligned to 16pt grid (origin={origin_y:.2}, k={k:.3}, err={err:.3}pt)"
        );
    }

    // Also verify explicit `--sorane-baseline-grid: 18pt` shorthand without explicit `line-snap`.
    let html_shorthand = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  body { --sorane-baseline-grid: 18pt; font-size: 10pt; line-height: 14pt; }
  h2 { font-size: 15pt; margin: 3pt 0 5pt 0; line-snap: none; }
</style></head>
<body>
  <h2>Section</h2>
  <p>Line one on explicit 18pt shorthand baseline grid.</p>
  <p>Line two also snaps onto exact 18pt grid cadence.</p>
</body></html>"#;
    let doc2 = prepare_document(html_shorthand, &[]);
    let tree2 = paginate_document(&doc2, &fonts).expect("paginate shorthand grid");
    let p2 = &tree2.pages[0];
    assert!((p2.baseline_grid_pt.unwrap_or(0.0) - 18.0).abs() < 0.05);
    let base2 = p2.margin_pt.top + 18.0 * 0.75;
    for item in &p2.items {
        if let DrawItem::TextRun { baseline_y, .. } = &item.item
            && matches!(item.tag, SemanticTag::Paragraph)
        {
            let k = (baseline_y - base2) / 18.0;
            assert!(
                (k - k.round()).abs() * 18.0 < 0.1,
                "shorthand baseline {baseline_y:.2}pt not on 18pt grid"
            );
        }
    }
}

#[test]
fn automatic_justification_preserves_natural_space_before_long_tokens() {
    let fonts = load_test_fonts();
    let render = |align: &str| {
        let html = format!(
            r#"<!doctype html><style>
        @page {{ size:270pt 300pt; margin:20pt }}
        body {{ margin:0; font-size:10pt; line-height:15pt }}
        p {{ text-align:{align} }}
        </style><p>Alpha Beta Gamma Supercalifragilisticexpialidociousword end.</p>"#
        );
        paginate_document(&prepare_document(&html, &[]), &fonts).unwrap()
    };
    let tree = render("justify");
    let natural = render("left");
    let first_line = |t: &sorane_typeset::layout::FragmentTree| {
        let mut first = None;
        let mut s = String::new();
        let mut advances = Vec::new();
        for ti in &t.pages[0].items {
            if let DrawItem::TextRun {
                text,
                baseline_y,
                glyphs,
                ..
            } = &ti.item
            {
                if (*first.get_or_insert(*baseline_y) - *baseline_y).abs() > 0.1 {
                    break;
                }
                s.push_str(text);
                advances.extend(glyphs.iter().map(|g| g.x_advance_pt));
            }
        }
        (s, advances)
    };
    assert_eq!(first_line(&tree).0.trim(), "Alpha Beta Gamma");
    assert_eq!(first_line(&tree), first_line(&natural));
    assert!(
        !tree
            .diagnostics
            .iter()
            .any(|d| d.code == "loose-justified-line")
    );
}

#[test]
fn layout_diagnostics_detects_overflows_and_loose_justified_lines_with_debug_overlay() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: 120mm 90mm; margin: 15mm; }
  body { font-size: 10pt; line-height: 15pt; --sorane-baseline-grid: 15pt; color: device-cmyk(0%, 0%, 0%, 100%); }
  .overflow-line { white-space: nowrap; }
  .loose { text-align: justify; text-align-last: justify; width: 70mm; }
</style>
</head>
<body>
  <p class="overflow-line">THIS_IS_AN_UNBREAKABLE_NOWRAP_LINE_THAT_INTENTIONALLY_OVERFLOWS_THE_RIGHT_CONTENT_MARGIN_BY_A_LARGE_AMOUNT</p>
  <p class="loose">Alpha Beta Gamma</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Diagnostics & Debug Overlay".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress_debug = PrepressOptions::new().with_debug_overlay(true);
    let (tree, pdf_debug) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress_debug,
    )
    .expect("render PDF/X-4 with debug overlay");

    assert!(
        tree.diagnostics
            .iter()
            .any(|d| d.code == "horizontal-line-overflow" && d.severity == "warning"),
        "expected horizontal-line-overflow diagnostic, got {:?}",
        tree.diagnostics
    );
    assert!(
        tree.diagnostics
            .iter()
            .any(|d| d.code == "loose-justified-line" && d.severity == "warning"),
        "expected loose-justified-line diagnostic, got {:?}",
        tree.diagnostics
    );

    let report = preflight_pdf(&tree, &pdf_debug, &opts, &prepress_debug);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "PF-10" && f.severity == PreflightSeverity::Warning),
        "expected PF-10 warning when debug_overlay is active on PDF/X-4, got {:?}",
        report.findings
    );
    assert_eq!(
        report.error_count, 0,
        "debug overlay in PDF/X-4 must remain structurally valid with 0 errors: {:?}",
        report.findings
    );
    assert!(
        audit_pdfx4_bytes(&pdf_debug).is_empty(),
        "PDF/X-4 structural audit failed with debug overlay: {:?}",
        audit_pdfx4_bytes(&pdf_debug)
    );

    // Compare against clean export without debug overlay: debug overlay adds guide vector geometry.
    let (_t2, pdf_clean) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("render clean PDF/X-4");
    assert!(
        pdf_debug.len() > pdf_clean.len(),
        "expected debug overlay PDF ({} bytes) to contain extra guide paths over clean PDF ({} bytes)",
        pdf_debug.len(),
        pdf_clean.len()
    );
    assert_eq!(Pdf::new(Arc::new(pdf_debug)).unwrap().pages().len(), 1);
}

#[test]
fn cmyk_linear_radial_and_repeating_gradients_pass_pdfx4_without_rgb_warning() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 14mm; }
  body { font-size: 10pt; color: device-cmyk(0%, 0%, 0%, 100%); }
  .grad-lin {
    height: 22mm;
    margin-bottom: 6mm;
    border-radius: 4pt;
    background-image: linear-gradient(90deg, device-cmyk(100%, 0%, 0%, 0%), device-cmyk(0%, 100%, 0%, 0%));
  }
  .grad-rad {
    height: 22mm;
    margin-bottom: 6mm;
    border-radius: 4pt;
    background-image: radial-gradient(circle at 30% 40%, device-cmyk(0%, 0%, 100%, 0%), device-cmyk(80%, 20%, 0%, 0%));
  }
  .grad-rep-lin {
    height: 16mm;
    margin-bottom: 6mm;
    background-image: repeating-linear-gradient(45deg, device-cmyk(20%, 0%, 0%, 0%) 0%, device-cmyk(20%, 0%, 0%, 0%) 15%, device-cmyk(0%, 0%, 0%, 15%) 15%, device-cmyk(0%, 0%, 0%, 15%) 30%);
  }
  .grad-rep-rad {
    height: 16mm;
    background-image: repeating-radial-gradient(circle at center, device-cmyk(0%, 30%, 30%, 0%) 0%, device-cmyk(0%, 0%, 0%, 10%) 25%);
  }
</style>
</head>
<body>
  <div class="grad-lin"><p>CMYK Linear Gradient</p></div>
  <div class="grad-rad"><p>CMYK Radial Gradient</p></div>
  <div class="grad-rep-lin"><p>CMYK Repeating Linear</p></div>
  <div class="grad-rep-rad"><p>CMYK Repeating Radial</p></div>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("CMYK Gradients".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_strict_preflight(true);
    let (tree, pdf) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("pure CMYK gradients must pass strict PDF/X-4");

    let mut lin_count = 0usize;
    let mut rad_count = 0usize;
    let mut max_rep_stops = 0usize;
    for item in &tree.pages[0].items {
        match &item.item {
            DrawItem::LinearGradient { stops, .. } => {
                lin_count += 1;
                max_rep_stops = max_rep_stops.max(stops.len());
                assert!(
                    stops
                        .iter()
                        .all(|s| matches!(s.effective_paint(), PaintColor::Cmyk { .. })),
                    "expected all linear gradient stops to preserve DeviceCMYK"
                );
            }
            DrawItem::RadialGradient { stops, .. } => {
                rad_count += 1;
                max_rep_stops = max_rep_stops.max(stops.len());
                assert!(
                    stops
                        .iter()
                        .all(|s| matches!(s.effective_paint(), PaintColor::Cmyk { .. })),
                    "expected all radial gradient stops to preserve DeviceCMYK"
                );
            }
            _ => {}
        }
    }
    assert_eq!(lin_count, 2, "expected linear + repeating-linear gradients");
    assert_eq!(rad_count, 2, "expected radial + repeating-radial gradients");
    assert!(
        max_rep_stops >= 6,
        "expected repeating gradient stops to unroll across [0, 1], max stops={max_rep_stops}"
    );

    let report = preflight_pdf(&tree, &pdf, &opts, &prepress);
    assert!(
        !report.findings.iter().any(|f| f.code == "PF-04"),
        "pure CMYK gradients must NOT emit PF-04 RGB warnings: {:?}",
        report.findings
    );
    assert_eq!(report.error_count, 0);
    assert!(audit_pdfx4_bytes(&pdf).is_empty());
    assert_eq!(Pdf::new(Arc::new(pdf)).unwrap().pages().len(), 1);
}

#[test]
fn box_shadow_transform_overflow_clip_and_word_spacing_render_deterministically() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 14mm; }
  body { font-size: 10pt; line-height: 15pt; }
  .card {
    background: #ffffff;
    border: 1pt solid #cfd8e3;
    border-radius: 6pt;
    padding: 8pt 10pt;
    margin-bottom: 10pt;
    box-shadow: 0 4pt 8pt rgba(0, 0, 0, 0.25), inset 0 1pt 3pt rgba(0, 0, 0, 0.15);
    overflow: hidden;
    transform: rotate(-2deg) translate(4pt, 2pt);
    transform-origin: center center;
  }
  .watermark {
    position: absolute;
    top: 35mm;
    left: 20mm;
    width: 80mm;
    padding: 6pt;
    opacity: 0.25;
    transform: rotate(-30deg) scale(1.1);
    transform-origin: 50% 50%;
    color: #c02040;
    font-weight: 700;
  }
  .ws-normal { word-spacing: normal; }
  .ws-wide { word-spacing: 8pt; }
</style>
</head>
<body>
  <div class="card"><p>Card with drop shadow, inset shadow, overflow clipping, and 2D transform.</p></div>
  <div class="watermark"><p>CONFIDENTIAL DRAFT</p></div>
  <p class="ws-normal">alpha beta gamma delta</p>
  <p class="ws-wide">alpha beta gamma delta</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Step 2 Visual Expressiveness".to_owned()),
        standard: PdfStandard::Default,
        ..Default::default()
    };
    let (tree_a, pdf_a) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("render first pass");
    let (_tree_b, pdf_b) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("render second pass");
    assert_eq!(pdf_a, pdf_b, "PDF output must remain byte-identical");

    let items = &tree_a.pages[0].items;
    let transform_pushes = items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::TransformPush { .. }))
        .count();
    let transform_pops = items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::TransformPop))
        .count();
    assert_eq!(
        transform_pushes, 2,
        "expected card + watermark TransformPush"
    );
    assert_eq!(
        transform_pops, 2,
        "TransformPush/TransformPop must be balanced"
    );

    let clip_pushes = items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::ClipPush { .. }))
        .count();
    let clip_pops = items
        .iter()
        .filter(|i| matches!(i.item, DrawItem::ClipPop))
        .count();
    assert!(
        clip_pushes >= 2 && clip_pushes == clip_pops,
        "expected balanced ClipPush/ClipPop for inset shadow and overflow:hidden (push={clip_pushes}, pop={clip_pops})"
    );

    // Drop shadow blur emits multiple rounded-rect shadow shells behind the card.
    let shadow_rects = items
        .iter()
        .filter(|i| {
            matches!(
                i.item,
                DrawItem::RoundedRect {
                    fill: Some(_),
                    stroke: None,
                    ..
                }
            )
        })
        .count();
    assert!(
        shadow_rects >= 6,
        "expected >= 6 vector blur shells for blurred box-shadow, got {shadow_rects}"
    );

    // Verify `word-spacing: 8pt` increases the horizontal advance of the 3 inter-word spaces by ~24pt.
    let mut normal_adv = None;
    let mut wide_adv = None;
    for item in items {
        if let DrawItem::TextRun {
            text, advance_pt, ..
        } = &item.item
            && text.contains("alpha beta gamma delta")
        {
            if normal_adv.is_none() {
                normal_adv = Some(*advance_pt);
            } else {
                wide_adv = Some(*advance_pt);
            }
        }
    }
    let (na, wa) = (
        normal_adv.expect("normal word-spacing run"),
        wide_adv.expect("wide word-spacing run"),
    );
    let diff = wa - na;
    assert!(
        (diff - 24.0).abs() < 0.75,
        "expected 3 spaces * 8pt = +24pt word-spacing delta, got +{diff:.2}pt (normal={na:.2}, wide={wa:.2})"
    );

    // Verify TransformPush conjugates cleanly under 2-up spread imposition without panicking.
    let imposed = impose_fragment_tree(
        &tree_a,
        &ImpositionOptions::new(ImpositionMode::Spread)
            .with_binding(BindingSide::Left)
            .with_first_page_alone(false),
    );
    assert_eq!(imposed.pages.len(), 1);
    assert_eq!(Pdf::new(Arc::new(pdf_a)).unwrap().pages().len(), 1);
}
