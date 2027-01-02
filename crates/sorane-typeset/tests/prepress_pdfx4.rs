// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for commercial offset prepress features:
//! - ISO 15930-7:2010 (PDF/X-4:2010) strict conformance checklist (X4-01..X4-23)
//! - Japanese double tonbo (内トンボ + 外トンボ + センタートンボ) geometry & non-intrusion
//! - PDF `Separation /All` registration color space on print marks, color bars & page info slug
//! - Neutral black -> single-plate K normalization and spot CMYK fallback consistency
//! - Built-in GWG 2022 commercial sheetfed offset preflight validation (PF-01..PF-07)

use std::{fs, sync::Arc};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::PaintColor,
    layout::{
        BindingSide, DrawItem, ImpositionMode, ImpositionOptions, impose_fragment_tree,
        paginate_document,
    },
    pdf::{
        PdfAttachment, PdfMetadata, PdfOptions, PdfStandard, PreflightSeverity, PrepressOptions,
        audit_pdfx4_bytes, preflight_fragment_tree, preflight_pdf,
    },
    prepare_document, render_html_to_pdf_with_prepress,
    style::MarkStyle,
};

const MM_TO_PT: f32 = 72.0 / 25.4;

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

/// Build a deterministic minimal valid ICC v2.1 CMYK printer (`prtr`) profile for testing.
fn make_minimal_cmyk_icc(device_class: &[u8; 4], major: u8, minor_nibble: u8) -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = major;
    icc[9] = minor_nibble << 4;
    icc[12..16].copy_from_slice(device_class);
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

fn pdf_contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn rasterize_page(pdf_bytes: &[u8], page_index: usize, scale: f32) -> hayro::vello_cpu::Pixmap {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    render(&pages[page_index], &cache, &interp, &rs, &ps)
}

fn count_non_white_pixels(pixmap: &hayro::vello_cpu::Pixmap) -> usize {
    pixmap
        .data()
        .iter()
        .filter(|px| px.r < 250 || px.g < 250 || px.b < 250)
        .count()
}

#[test]
fn japanese_double_tonbo_registration_color_bars_page_info_and_strict_pdfx4() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
  @page {
    size: A5;
    margin: 15mm;
    bleed: auto;
    marks: japanese;
    background-color: device-cmyk(0.02, 0.0, 0.0, 0.0);
  }
  h1 {
    color: spot("DIC 156", 100%, device-cmyk(0, 0.85, 0.9, 0));
    font-size: 16pt;
  }
  p {
    color: #000000;
    font-size: 10pt;
  }
  .accent {
    color: device-cmyk(0.85, 0.25, 0.0, 0.1);
  }
</style>
</head>
<body>
  <h1>日本式二重トンボ商業印刷テスト</h1>
  <p>本文の黒文字は自動的に K100% 単版へ正規化されます。<a href="https://example.com">外部リンク</a>は PDF/X-4 では注釈抑止されます。</p>
  <p class="accent">CMYK 指定テキスト。</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("商業印刷見本".to_owned()),
        lang: Some("ja".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfX4,
        enable_links: true,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
    };
    let meta = PdfMetadata::new()
        .with_author("印刷太郎")
        .with_subject("オフセット入稿検証")
        .with_keywords(["PDF/X-4".to_owned(), "日本式トンボ".to_owned()])
        .with_creator("sorane-typeset-test")
        .with_document_id("doc-offset-001");
    let prepress = PrepressOptions::new()
        .with_color_bars(true)
        .with_page_info(true)
        .with_strict_preflight(true);

    let (tree, pdf_bytes) =
        render_html_to_pdf_with_prepress(html, &[], &fonts, &opts, &meta, &prepress)
            .expect("strict PDF/X-4 with Japanese tonbo should succeed");

    // 1. PageFragment marks_style & bleed: auto -> 3mm for Japanese marks.
    let page = &tree.pages[0];
    assert_eq!(page.marks_style, MarkStyle::Japanese);
    assert!(page.marks.crop && page.marks.cross);
    let expected_bleed = 3.0 * MM_TO_PT;
    assert!(
        (page.bleed_pt - expected_bleed).abs() < 0.05,
        "bleed: auto for Japanese marks should resolve to 3mm ({expected_bleed}pt), got {}",
        page.bleed_pt
    );

    // 2. Spot CMYK fallback parsed accurately.
    let has_cmyk_spot = page.items.iter().any(|ti| {
        matches!(
            &ti.item,
            sorane_typeset::layout::DrawItem::TextRun {
                color: PaintColor::Spot {
                    name,
                    tint: 255,
                    fallback_cmyk: Some([0, 217, 230, 0]),
                    ..
                },
                ..
            } if name == "DIC 156"
        )
    });
    assert!(
        has_cmyk_spot,
        "expected PaintColor::Spot with CMYK fallback"
    );

    // 3. Structural PDF/X-4 audit (X4-01..X4-23) must pass with zero findings.
    let x4_findings = audit_pdfx4_bytes(&pdf_bytes);
    assert!(
        x4_findings.is_empty(),
        "expected zero PDF/X-4 structural findings, got: {x4_findings:#?}"
    );
    let full_report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(
        full_report.passed,
        "expected full preflight to pass, got: {full_report:#?}"
    );
    assert_eq!(full_report.spot_colorants, vec!["DIC 156".to_owned()]);

    // 4. Registration color space `/Separation /All`, `/DeviceCMYK` normalization, CMYK transparency group.
    assert!(
        pdf_contains(&pdf_bytes, b"/Separation") && pdf_contains(&pdf_bytes, b"/All"),
        "print marks must use PDF Separation /All registration color space"
    );
    assert!(
        pdf_contains(&pdf_bytes, b"/DeviceCMYK"),
        "CMYK color spaces should be normalized to /DeviceCMYK"
    );
    assert!(
        pdf_contains(
            &pdf_bytes,
            b"/Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>"
        ),
        "PDF/X-4 pages must declare CMYK transparency blend space"
    );
    assert!(
        !pdf_contains(&pdf_bytes, b"/Subtype /Link"),
        "PDF/X-4 must suppress /Link annotations inside printable area"
    );

    // 5. XMP & /Info synchronization checks.
    assert!(pdf_contains(
        &pdf_bytes,
        b"<xmp:MetadataDate>2026-01-01T00:00:00Z</xmp:MetadataDate>"
    ));
    assert!(pdf_contains(&pdf_bytes, b"<dc:creator>"));
    assert!(pdf_contains(&pdf_bytes, b"<dc:description>"));
    assert!(pdf_contains(&pdf_bytes, b"<pdf:Keywords>PDF/X-4, "));
    assert!(pdf_contains(&pdf_bytes, b"/Author "));
    assert!(pdf_contains(&pdf_bytes, b"/Subject "));
    assert!(pdf_contains(&pdf_bytes, b"/Keywords "));

    // 6. Verify MediaBox = TrimBox + 2 * 15mm (3mm bleed + 9mm tonbo + 3mm outer margin)
    //    and ensure hayro parses & rasterizes the PDF cleanly.
    let parsed = Pdf::new(Arc::new(pdf_bytes.clone())).expect("hayro should parse PDF/X-4");
    let media_dims = parsed.pages()[0].media_box();
    let expected_offset = 15.0 * MM_TO_PT;
    let expected_media_w = page.size.width_pt + 2.0 * expected_offset;
    let expected_media_h = page.size.height_pt + 2.0 * expected_offset;
    assert!(
        ((media_dims.x1 - media_dims.x0) as f32 - expected_media_w).abs() < 0.5,
        "MediaBox width {} should match trim + 30mm ({expected_media_w})",
        media_dims.x1 - media_dims.x0
    );
    assert!(
        ((media_dims.y1 - media_dims.y0) as f32 - expected_media_h).abs() < 0.5,
        "MediaBox height {} should match trim + 30mm ({expected_media_h})",
        media_dims.y1 - media_dims.y0
    );

    // 7. Verify neutral black text (#000000) was emitted as single-plate K (0 0 0 1) in page stream.
    let stream = String::from_utf8_lossy(
        parsed.pages()[0]
            .page_stream()
            .expect("decoded page stream"),
    )
    .into_owned();
    assert!(
        stream.contains("0 0 0 1 scn") || stream.contains("0 0 0 1 k"),
        "expected neutral #000 text to be normalized to single-plate K (0 0 0 1), stream excerpt:\n{}",
        &stream[..stream.len().min(1200)]
    );

    // 8. Rasterize to verify marks, color bars, slug, and text draw without errors.
    let pixmap = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(
        count_non_white_pixels(&pixmap) > 1000,
        "expected visible text, double tonbo, color bars, and page info slug"
    );
}

#[test]
fn pdfx4_rejects_non_prtr_icc_high_icc_version_and_attachments() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html><html><head><style>@page{size:A5;}</style></head><body><p>Test</p></body></html>"#;

    // 1. Monitor (`mntr`) ICC profile rejected.
    let mntr_icc = make_minimal_cmyk_icc(b"mntr", 2, 1);
    let opts_mntr = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(mntr_icc),
        ..Default::default()
    };
    let err = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts_mntr,
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect_err("non-prtr ICC profile must be rejected for PDF/X-4");
    assert!(
        err.to_string().contains("prtr"),
        "unexpected error message: {err}"
    );

    // 2. ICC v4.3 rejected (ISO 15930-7:2010 requires <= 4.2).
    let v43_icc = make_minimal_cmyk_icc(b"prtr", 4, 3);
    let opts_v43 = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(v43_icc),
        ..Default::default()
    };
    let err = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts_v43,
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect_err("ICC v4.3 must be rejected for PDF/X-4:2010");
    assert!(
        err.to_string().contains("4.2"),
        "unexpected error message: {err}"
    );

    // 3. Embedded attachments rejected in PDF/X-4 (ISO 15930-7 §6.15).
    let valid_icc = make_minimal_cmyk_icc(b"prtr", 2, 1);
    let opts_ok = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(valid_icc),
        ..Default::default()
    };
    let meta_att = PdfMetadata::new().with_attachment(PdfAttachment::new(
        "data.json",
        "application/json",
        b"{}".to_vec(),
    ));
    let err = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts_ok,
        &meta_att,
        &PrepressOptions::default(),
    )
    .expect_err("PDF/X-4 must reject embedded attachments");
    assert!(
        err.to_string().contains("attachments"),
        "unexpected error message: {err}"
    );
}

#[test]
fn preflight_detects_tac_rich_black_hairline_low_dpi_and_spot_conflict() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    // 1x1 PNG rendered at 72pt x 72pt = 1.0 dpi (triggers PF-01 Error).
    let tiny_png_uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg==";
    let html = format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page {{ size: A5; margin: 15mm; bleed: 3mm; marks: japanese; }}
  .heavy {{ color: device-cmyk(1, 1, 1, 1); font-size: 9pt; }}
  .rgb-text {{ color: #cc2244; }}
  table {{ border-collapse: collapse; width: 100%; }}
  td {{ border: 0.1pt solid device-cmyk(0, 0, 0, 1); padding: 2pt; }}
  .spot-a {{ color: spot("BrandRed", 100%, device-cmyk(0, 0.9, 0.9, 0)); }}
  .spot-b {{ color: spot("BrandRed", 100%, device-cmyk(0, 0.5, 0.5, 0)); }}
</style>
</head>
<body>
  <p class="heavy">400% TAC rich-black small text.</p>
  <p class="rgb-text">Colored sRGB text.</p>
  <table><tr><td>Hairline cell border</td></tr></table>
  <p class="spot-a">Spot definition A</p>
  <p class="spot-b">Spot definition B (conflicting alternate)</p>
  <img src="{tiny_png_uri}" style="width: 72pt; height: 72pt;" alt="low dpi">
</body>
</html>"#
    );

    let doc = sorane_typeset::prepare_document(&html, &[]);
    let mut tree = sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap();
    // Inject a trim-touching rect (x=0) that fails to extend into the 3mm bleed area (triggers PF-07)
    // and an explicit 0.1pt hairline rule (triggers PF-03).
    tree.pages[0]
        .items
        .push(sorane_typeset::layout::TaggedDrawItem {
            tag: sorane_typeset::layout::SemanticTag::Artifact,
            item: sorane_typeset::layout::DrawItem::Rect {
                rect: sorane_typeset::layout::RectPt {
                    x: 0.0,
                    y: 20.0,
                    w: 80.0,
                    h: 20.0,
                },
                fill: Some(PaintColor::cmyk(50, 0, 0, 0)),
                stroke: None,
            },
        });
    tree.pages[0]
        .items
        .push(sorane_typeset::layout::TaggedDrawItem {
            tag: sorane_typeset::layout::SemanticTag::Artifact,
            item: sorane_typeset::layout::DrawItem::Line {
                x1: 20.0,
                y1: 50.0,
                x2: 120.0,
                y2: 50.0,
                color: PaintColor::cmyk(0, 0, 0, 255),
                width_pt: 0.1,
            },
        });

    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_strict_preflight(true);

    let report = preflight_fragment_tree(&tree, &opts, &prepress);
    assert!(!report.passed, "report should fail preflight");
    assert_eq!(report.max_tac_pct, 400);
    assert!(
        report.min_image_dpi.is_some_and(|d| d < 2.0),
        "expected ~1 dpi image, got {:?}",
        report.min_image_dpi
    );

    let has_code = |code: &str, sev: PreflightSeverity| {
        report
            .findings
            .iter()
            .any(|f| f.code == code && f.severity == sev)
    };
    assert!(
        has_code("PF-01", PreflightSeverity::Error),
        "missing PF-01 low DPI error"
    );
    assert!(
        has_code("PF-02", PreflightSeverity::Error),
        "missing PF-02 TAC error"
    );
    assert!(
        has_code("PF-03", PreflightSeverity::Warning),
        "missing PF-03 hairline warning"
    );
    assert!(
        has_code("PF-04", PreflightSeverity::Warning),
        "missing PF-04 RGB warning"
    );
    assert!(
        has_code("PF-05", PreflightSeverity::Warning),
        "missing PF-05 rich-black small text warning"
    );
    assert!(
        has_code("PF-06", PreflightSeverity::Error),
        "missing PF-06 spot conflict error"
    );
    assert!(
        has_code("PF-07", PreflightSeverity::Warning),
        "missing PF-07 bleed shortage warning"
    );

    // Strict export must fail on spot conflict / preflight errors.
    let err = sorane_typeset::pdf::render_pdf_with_prepress(
        &tree,
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect_err("strict PDF/X-4 render should reject conflicting spot colors and preflight errors");
    assert!(
        err.to_string().contains("BrandRed") || err.to_string().contains("preflight"),
        "unexpected error: {err}"
    );
}

#[test]
fn japanese_tonbo_zero_bleed_override_and_single_icc_stream() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    // No CSS marks/bleed declared; override to Japanese marks via PrepressOptions.
    let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; }
  p { color: device-cmyk(0.2, 0.4, 0.0, 0.1); }
</style>
</head>
<body>
  <p>CMYK content with CLI/API Japanese tonbo override and zero bleed.</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Zero Bleed Tonbo".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new()
        .with_marks_style(MarkStyle::Japanese)
        .with_strict_preflight(true);

    let (_tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("Japanese tonbo with bleed=0 should pass strict PDF/X-4");

    assert!(audit_pdfx4_bytes(&pdf_bytes).is_empty());
    assert!(pdf_contains(&pdf_bytes, b"/Separation") && pdf_contains(&pdf_bytes, b"/All"));

    // Verify the 4-channel CMYK ICC stream is embedded only once (reused by OutputIntent).
    let icc_count = pdf_bytes.windows(4).filter(|w| *w == b"/N 4").count();
    assert_eq!(
        icc_count, 1,
        "CMYK ICC profile should be embedded exactly once (deduplicated), found {icc_count}"
    );

    let pixmap = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(count_non_white_pixels(&pixmap) > 500);
}

#[test]
fn overprint_auto_k100_small_text_and_explicit_css_modes() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; }
  .small-k { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
  .large-k { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 18pt; }
  .knockout-k { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; -sorane-overprint: none; }
  .stroke-op { -sorane-overprint: stroke; border: 1pt solid device-cmyk(100%, 0%, 0%, 0%); padding: 4pt; }
  .all-op { -sorane-overprint: all; background: device-cmyk(0%, 100%, 0%, 0%); border: 1pt solid device-cmyk(100%, 0%, 0%, 0%); color: device-cmyk(100%, 0%, 0%, 0%); padding: 4pt; }
</style>
</head>
<body>
  <p class="small-k">Auto overprinted pure K100% small text.</p>
  <p class="large-k">Large K100% heading (no auto overprint).</p>
  <p class="knockout-k">Explicitly knocked-out small K100% text.</p>
  <div class="stroke-op"><p>Stroke overprint box</p></div>
  <div class="all-op"><p>Fill and stroke overprint box</p></div>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Overprint Proof".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc.clone()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_strict_preflight(true);

    let (_tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("overprint PDF/X-4 should succeed under strict preflight");

    assert!(
        audit_pdfx4_bytes(&pdf_bytes).is_empty(),
        "PDF/X-4 audit failed: {:?}",
        audit_pdfx4_bytes(&pdf_bytes)
    );
    // Fill overprint (auto K100% small text), stroke overprint, and all overprint ExtGState objects.
    assert!(
        pdf_contains(&pdf_bytes, b"/Type /ExtGState /OP false /op true /OPM 1"),
        "missing fill overprint ExtGState for K100% small text"
    );
    assert!(
        pdf_contains(&pdf_bytes, b"/Type /ExtGState /OP true /op false /OPM 1"),
        "missing stroke overprint ExtGState"
    );
    assert!(
        pdf_contains(&pdf_bytes, b"/Type /ExtGState /OP true /op true /OPM 1"),
        "missing all overprint ExtGState"
    );
    // Verify sentinel coordinates were completely stripped from all streams.
    assert!(
        !pdf_contains(&pdf_bytes, b"-98765"),
        "prepress sentinel leaked into final PDF"
    );

    // Verify `overprint_black_text = false` disables automatic K100% small-text overprint.
    let simple_k_html = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  p { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
</style></head><body><p>Plain K100% text.</p></body></html>"#;
    let (_t2, pdf_no_auto) = render_html_to_pdf_with_prepress(
        simple_k_html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::new().with_overprint_black_text(false),
    )
    .expect("PDF/X-4 without auto black overprint should succeed");
    assert!(
        !pdf_contains(&pdf_no_auto, b"/OPM 1"),
        "overprint ExtGState should not be emitted when overprint_black_text is false"
    );

    let pixmap = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(count_non_white_pixels(&pixmap) > 500);
}

#[test]
fn white_overprint_is_suppressed_and_flagged_pf08() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; }
  .bad-white {
    -sorane-overprint: fill;
    background: device-cmyk(0%, 0%, 0%, 0%);
    color: device-cmyk(0%, 0%, 0%, 0%);
    padding: 6pt;
  }
  .spot-white {
    -sorane-overprint: fill;
    color: spot("White", 100%, device-cmyk(0%, 0%, 0%, 0%));
  }
</style>
</head>
<body>
  <div class="bad-white">CMYK 0/0/0/0 white with overprint (must be suppressed &amp; flagged PF-08)</div>
  <p class="spot-white">Spot White ink plate at 100% tint (allowed to overprint)</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("White Overprint Suppression".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_overprint_black_text(false);

    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("non-strict render should succeed while suppressing white overprint");

    let report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "PF-08" && f.severity == PreflightSeverity::Error),
        "expected PF-08 Error for white CMYK 0/0/0/0 overprint, got {:?}",
        report.findings
    );

    // Spot White ink (tint 100%) IS allowed to overprint, so `/op true /OPM 1` exists for it.
    assert!(pdf_contains(&pdf_bytes, b"/OP false /op true /OPM 1"));

    // A document containing ONLY CMYK 0/0/0/0 white with `-sorane-overprint: all` must emit ZERO `/OPM 1`.
    let white_only_html = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  p { -sorane-overprint: all; color: device-cmyk(0%, 0%, 0%, 0%); background: #ffffff; }
</style></head><body><p>White only</p></body></html>"#;
    let (_t2, white_only_pdf) = render_html_to_pdf_with_prepress(
        white_only_html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("white-only PDF should render with overprint suppressed");
    assert!(
        !pdf_contains(&white_only_pdf, b"/OPM 1"),
        "white-only overprint must be completely suppressed in PDF output"
    );
}

#[test]
fn iso_19593_1_processing_steps_ocg_layers_and_metadata() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; bleed: 3mm; marks: japanese; }
  .artwork { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
  .cut {
    -sorane-processing-step: structural-cutting;
    border: 0.5pt solid spot(CutContour, device-cmyk(0%, 100%, 0%, 0%));
    color: spot(CutContour, device-cmyk(0%, 100%, 0%, 0%));
    padding: 4pt;
  }
  .crease {
    -sorane-processing-step: structural-creasing;
    border: 0.5pt solid spot(Crease, device-cmyk(100%, 0%, 100%, 0%));
    color: spot(Crease, device-cmyk(100%, 0%, 100%, 0%));
    padding: 4pt;
  }
  .varnish {
    -sorane-processing-step: varnish;
    background: spot(SpotVarnish, device-cmyk(20%, 0%, 0%, 0%));
    color: spot(SpotVarnish, device-cmyk(20%, 0%, 0%, 0%));
    padding: 4pt;
  }
  .white-plate {
    -sorane-processing-step: white;
    background: spot(WhiteInk, device-cmyk(0%, 0%, 0%, 0%));
    color: spot(WhiteInk, device-cmyk(0%, 0%, 0%, 0%));
    padding: 4pt;
  }
</style>
</head>
<body>
  <p class="artwork">Regular CMYK artwork content.</p>
  <div class="cut"><p>Cutting dieline</p></div>
  <div class="crease"><p>Creasing line</p></div>
  <div class="varnish"><p>Spot gloss varnish area</p></div>
  <div class="white-plate"><p>Opaque white underprint</p></div>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("ISO 19593-1 Packaging Proof".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_strict_preflight(true);

    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("ISO 19593-1 PDF/X-4 should pass strict preflight");

    let x4_errors = audit_pdfx4_bytes(&pdf_bytes);
    assert!(
        x4_errors.is_empty(),
        "ISO 15930-7 + OCG audit errors: {x4_errors:?}"
    );

    let report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(
        report.passed,
        "preflight should pass: {:?}",
        report.findings
    );
    assert_eq!(
        report.processing_steps,
        vec![
            "Structural/Creasing".to_owned(),
            "Structural/Cutting".to_owned(),
            "Varnish".to_owned(),
            "White".to_owned(),
        ]
    );

    // Verify Catalog `/OCProperties`, default config `/BaseState /ON`, `/Order`, and ISO 19593-1 OCG metadata.
    assert!(pdf_contains(&pdf_bytes, b"/OCProperties << /OCGs ["));
    assert!(pdf_contains(&pdf_bytes, b"/BaseState /ON /Order ["));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Name (Structural - Cutting) /Intent [/View /Design] /Usage << /Print << /PrintState /OFF >> /View << /ViewState /ON >> >> /GTS_Metadata << /GTS_ProcStepsGroup /Structural /GTS_ProcStepsType /Cutting >>"
    ));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Name (Structural - Creasing) /Intent [/View /Design] /Usage << /Print << /PrintState /OFF >> /View << /ViewState /ON >> >> /GTS_Metadata << /GTS_ProcStepsGroup /Structural /GTS_ProcStepsType /Creasing >>"
    ));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Name (Varnish) /Intent [/View /Design] /Usage << /Print << /PrintState /ON >> /View << /ViewState /ON >> >> /GTS_Metadata << /GTS_ProcStepsGroup /Varnish >>"
    ));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Name (White) /Intent [/View /Design] /Usage << /Print << /PrintState /ON >> /View << /ViewState /ON >> >> /GTS_Metadata << /GTS_ProcStepsGroup /White >>"
    ));
    // Form XObjects must attach `/OC` and automatic overprint (`/OP true` for dieline strokes, `/op true` for fills).
    assert!(pdf_contains(&pdf_bytes, b"/OC "));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Type /ExtGState /OP true /op false /OPM 1"
    ));
    assert!(pdf_contains(
        &pdf_bytes,
        b"/Type /ExtGState /OP false /op true /OPM 1"
    ));

    // Also verify Default PDF (non-PDF/X-4) emits ISO 19593-1 OCG layers cleanly.
    let default_opts = PdfOptions::default();
    let (_t_def, default_pdf) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &default_opts,
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("ISO 19593-1 OCG layers should work in PdfStandard::Default too");
    assert!(pdf_contains(
        &default_pdf,
        b"/GTS_ProcStepsGroup /Structural /GTS_ProcStepsType /Cutting"
    ));

    // Verify `hayro` parses and rasterizes the layered PDF/X-4 cleanly.
    let pixmap = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(count_non_white_pixels(&pixmap) > 500);
}

#[test]
fn iso_19593_1_preflight_pf09_checks_non_spot_and_knockout() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; }
  .bad-cmyk-cut {
    -sorane-processing-step: structural-cutting;
    border: 0.5pt solid device-cmyk(0%, 100%, 0%, 0%);
    color: device-cmyk(0%, 100%, 0%, 0%);
    padding: 4pt;
  }
  .bad-knockout-varnish {
    -sorane-processing-step: varnish;
    -sorane-overprint: none;
    color: spot(SpotVarnish, device-cmyk(20%, 0%, 0%, 0%));
  }
</style>
</head>
<body>
  <div class="bad-cmyk-cut">Non-spot CMYK cutting layer (PF-09 Warning)</div>
  <p class="bad-knockout-varnish">Knockout varnish layer (PF-09 Error)</p>
</body>
</html>"#;

    let doc = sorane_typeset::prepare_document(html, &[]);
    let tree = sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap();
    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        ..Default::default()
    };
    let report = preflight_fragment_tree(&tree, &opts, &PrepressOptions::new());
    assert!(!report.passed);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "PF-09" && f.severity == PreflightSeverity::Warning),
        "expected PF-09 Warning for non-spot processing step, got {:?}",
        report.findings
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "PF-09" && f.severity == PreflightSeverity::Error),
        "expected PF-09 Error for explicit knockout on processing step, got {:?}",
        report.findings
    );
}

/// Deterministic minimal baseline JPEG generator supporting 3-channel RGB or 4-channel Adobe CMYK.
/// Every 8x8 block encodes DC diff = 0 (1-bit Huffman code `0`) and AC EOB (1-bit code `0`),
/// producing a valid solid mid-tone JPEG without external encoder dependencies.
fn make_minimal_baseline_jpeg(width: u16, height: u16, components: u8) -> Vec<u8> {
    assert!(matches!(components, 1 | 3 | 4));
    let mut out = Vec::new();
    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // Adobe APP14 marker (transform = 0 -> raw CMYK when components == 4, raw RGB when 3)
    if components == 4 {
        out.extend_from_slice(&[
            0xFF, 0xEE, 0x00, 0x0E, b'A', b'd', b'o', b'b', b'e', 0x00, 0x64, 0x00, 0x00, 0x00,
            0x00, 0x00,
        ]);
    }
    // DQT: table 0, 8-bit precision, all 1s
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
    out.resize(out.len() + 64, 0x01);
    // SOF0: baseline DCT, 8-bit, 1x1 sampling for each component
    let sof_len = 8 + 3 * u16::from(components);
    out.extend_from_slice(&[0xFF, 0xC0]);
    out.extend_from_slice(&sof_len.to_be_bytes());
    out.push(8);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.push(components);
    for cid in 1..=components {
        out.extend_from_slice(&[cid, 0x11, 0x00]);
    }
    // DHT DC table 0: 1-bit code `0` -> symbol 0x00 (DC diff = 0)
    out.extend_from_slice(&[
        0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
    ]);
    // DHT AC table 0: 1-bit code `0` -> symbol 0x00 (EOB)
    out.extend_from_slice(&[
        0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00,
    ]);
    // SOS
    let sos_len = 6 + 2 * u16::from(components);
    out.extend_from_slice(&[0xFF, 0xDA]);
    out.extend_from_slice(&sos_len.to_be_bytes());
    out.push(components);
    for cid in 1..=components {
        out.extend_from_slice(&[cid, 0x00]);
    }
    out.extend_from_slice(&[0x00, 0x3F, 0x00]);
    // Entropy scan: 2 zero bits per block (DC=0, AC=EOB) -> 2 * components bits per MCU.
    let mcus = usize::from(width.div_ceil(8)) * usize::from(height.div_ceil(8));
    let total_bits = mcus * 2 * usize::from(components);
    let scan_bytes = total_bits.div_ceil(8);
    out.resize(out.len() + scan_bytes, 0x00);
    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn native_cmyk_jpeg_passthrough_and_raster_colorspace_preflight() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    // 400x400 px rendered at 72pt x 72pt = 400 DPI (>= 300 DPI) -> zero PF-01 warnings.
    let cmyk_jpeg = make_minimal_baseline_jpeg(400, 400, 4);
    let cmyk_b64 = encode_base64(&cmyk_jpeg);
    let html_cmyk = format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page {{ size: A5; margin: 15mm; }}
  p {{ color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }}
  img {{ width: 72pt; height: 72pt; display: block; }}
</style>
</head>
<body>
  <p>Native 4-channel Adobe CMYK JPEG passthrough:</p>
  <img src="data:image/jpeg;base64,{cmyk_b64}" alt="CMYK test image">
</body>
</html>"#
    );

    let opts = PdfOptions {
        title: Some("Native CMYK JPEG Proof".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc.clone()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new().with_strict_preflight(true);

    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        &html_cmyk,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("PDF/X-4 with native 4-channel CMYK JPEG should succeed");

    let report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(report.passed, "expected pass, got {:?}", report.findings);
    assert_eq!(report.cmyk_image_count, 1);
    assert_eq!(report.rgb_image_count, 0);
    assert!(
        !report.findings.iter().any(|f| f.code == "PF-04"),
        "native CMYK JPEG must not trigger PF-04 warning, got {:?}",
        report.findings
    );
    assert!(
        audit_pdfx4_bytes(&pdf_bytes).is_empty(),
        "PDF/X-4 audit failed: {:?}",
        audit_pdfx4_bytes(&pdf_bytes)
    );
    assert!(
        pdf_contains(&pdf_bytes, b"/Filter/DCTDecode")
            || pdf_contains(&pdf_bytes, b"/Filter /DCTDecode"),
        "CMYK JPEG should pass through losslessly with /Filter /DCTDecode"
    );
    assert!(
        pdf_contains(&pdf_bytes, b"/Decode[1 0 1 0 1 0 1 0]")
            || pdf_contains(&pdf_bytes, b"/Decode [1 0 1 0 1 0 1 0]"),
        "Adobe CMYK JPEG should carry inverted /Decode [1 0 1 0 1 0 1 0]"
    );
    assert!(
        !pdf_contains(&pdf_bytes, b"/DeviceRGB"),
        "PDF/X-4 output must not contain uncalibrated /DeviceRGB"
    );

    let pixmap = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(
        count_non_white_pixels(&pixmap) > 2000,
        "CMYK JPEG and text should visibly render in hayro"
    );

    // Contrast: 3-channel RGB JPEG must increment rgb_image_count and emit PF-04 Warning.
    let rgb_jpeg = make_minimal_baseline_jpeg(400, 400, 3);
    let rgb_b64 = encode_base64(&rgb_jpeg);
    let html_rgb = format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page {{ size: A5; margin: 15mm; }}
  p {{ color: device-cmyk(0%, 0%, 0%, 100%); }}
  img {{ width: 72pt; height: 72pt; display: block; }}
</style>
</head>
<body>
  <p>RGB JPEG triggers PF-04:</p>
  <img src="data:image/jpeg;base64,{rgb_b64}" alt="RGB test image">
</body>
</html>"#
    );
    let doc_rgb = prepare_document(&html_rgb, &[]);
    let tree_rgb = paginate_document(&doc_rgb, &fonts).unwrap();
    let report_rgb = preflight_fragment_tree(&tree_rgb, &opts, &prepress);
    assert!(report_rgb.passed);
    assert_eq!(report_rgb.cmyk_image_count, 0);
    assert_eq!(report_rgb.rgb_image_count, 1);
    assert!(
        report_rgb
            .findings
            .iter()
            .any(|f| f.code == "PF-04" && f.severity == PreflightSeverity::Warning),
        "expected PF-04 Warning for RGB raster image, got {:?}",
        report_rgb.findings
    );
}

#[test]
fn booklet_imposition_left_and_right_binding_creep_and_fold_marks() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page {
    size: A5;
    margin: 15mm;
    bleed: 3mm;
    marks: japanese;
    background-color: device-cmyk(0.02, 0.0, 0.0, 0.0);
  }
  section { break-after: page; }
  section:last-child { break-after: auto; }
  p { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
</style>
</head>
<body>
  <section><p>MARKER-P1</p></section>
  <section><p>MARKER-P2</p></section>
  <section><p>MARKER-P3</p></section>
  <section><p>MARKER-P4</p></section>
  <section><p>MARKER-P5</p></section>
  <section><p>MARKER-P6</p></section>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let raw_tree = paginate_document(&doc, &fonts).unwrap();
    assert_eq!(raw_tree.pages.len(), 6);
    let slot_w = raw_tree.pages[0].size.width_pt;
    let slot_h = raw_tree.pages[0].size.height_pt;

    let find_marker_x =
        |page: &sorane_typeset::layout::PageFragment, needle: &str| -> Option<f32> {
            page.items.iter().find_map(|ti| match &ti.item {
                DrawItem::TextRun { x, text, .. } if text.contains(needle) => Some(*x),
                _ => None,
            })
        };
    let orig_x_p1 = find_marker_x(&raw_tree.pages[0], "MARKER-P1").unwrap();
    let orig_x_p3 = find_marker_x(&raw_tree.pages[2], "MARKER-P3").unwrap();
    let orig_x_p6 = find_marker_x(&raw_tree.pages[5], "MARKER-P6").unwrap();

    // 1) Left binding (左綴じ) with 1.2mm total creep across 2 physical sheets (6 pages padded to 8 -> 4 sheet sides).
    let creep_mm = 1.2_f32;
    let creep_pt = creep_mm * MM_TO_PT;
    let left_imp = ImpositionOptions::new(ImpositionMode::Booklet)
        .with_binding(BindingSide::Left)
        .with_creep_mm(creep_mm);
    let imposed_left = impose_fragment_tree(&raw_tree, &left_imp);
    assert_eq!(imposed_left.pages.len(), 4);
    for p in &imposed_left.pages {
        assert!((p.size.width_pt - 2.0 * slot_w).abs() < 0.05);
        assert!((p.size.height_pt - slot_h).abs() < 0.05);
        assert_eq!(p.fold_marks_x_pt.len(), 1);
        assert!((p.fold_marks_x_pt[0] - slot_w).abs() < 0.05);
    }

    // Sheet 0 Front (outer, creep = 0): [blank | P1]
    assert!(find_marker_x(&imposed_left.pages[0], "MARKER-P6").is_none());
    let s0_p1_x = find_marker_x(&imposed_left.pages[0], "MARKER-P1").unwrap();
    assert!((s0_p1_x - (slot_w + orig_x_p1)).abs() < 0.05);

    // Sheet 0 Back (outer, creep = 0): [P2 | blank]
    let s0_p2_x = find_marker_x(&imposed_left.pages[1], "MARKER-P2").unwrap();
    assert!(s0_p2_x < slot_w);

    // Sheet 1 Front (inner, creep = +creep_pt on left, -creep_pt on right): [P6 | P3]
    let s1_p6_x = find_marker_x(&imposed_left.pages[2], "MARKER-P6").unwrap();
    let s1_p3_x = find_marker_x(&imposed_left.pages[2], "MARKER-P3").unwrap();
    assert!(
        (s1_p6_x - (orig_x_p6 + creep_pt)).abs() < 0.05,
        "left half inner page should shift inward (+creep): got {s1_p6_x}, expected {}",
        orig_x_p6 + creep_pt
    );
    assert!(
        (s1_p3_x - (slot_w + orig_x_p3 - creep_pt)).abs() < 0.05,
        "right half inner page should shift inward (-creep): got {s1_p3_x}, expected {}",
        slot_w + orig_x_p3 - creep_pt
    );

    // Sheet 1 Back (inner): [P4 | P5]
    assert!(find_marker_x(&imposed_left.pages[3], "MARKER-P4").unwrap() < slot_w);
    assert!(find_marker_x(&imposed_left.pages[3], "MARKER-P5").unwrap() > slot_w);

    // Render strict PDF/X-4 directly via PrepressOptions::with_imposition.
    let opts = PdfOptions {
        title: Some("Booklet Imposition Proof".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc.clone()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress_left = PrepressOptions::new()
        .with_imposition(left_imp)
        .with_color_bars(true)
        .with_page_info(true)
        .with_strict_preflight(true);
    let (_t, pdf_left) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress_left,
    )
    .expect("strict PDF/X-4 booklet imposition should succeed");
    let report_left = preflight_pdf(&raw_tree, &pdf_left, &opts, &prepress_left);
    assert!(
        report_left.passed,
        "expected clean preflight, got {:?}",
        report_left.findings
    );
    assert_eq!(report_left.page_count, 4);
    assert!(
        !report_left.findings.iter().any(|f| f.code == "PF-07"),
        "full-bleed imposed booklet should not trigger false PF-07 bleed warnings: {:?}",
        report_left.findings
    );
    assert!(audit_pdfx4_bytes(&pdf_left).is_empty());
    let hayro_pdf = Pdf::new(Arc::new(pdf_left.clone())).unwrap();
    assert_eq!(hayro_pdf.pages().len(), 4);
    for idx in 0..4 {
        let pm = rasterize_page(&pdf_left, idx, 0.75);
        assert!(count_non_white_pixels(&pm) > 500);
    }

    // 2) Right binding (右綴じ / Japanese vertical):
    // Sheet 0 Front: [P1 | blank], Sheet 0 Back: [blank | P2],
    // Sheet 1 Front: [P3 | P6],    Sheet 1 Back: [P5 | P4].
    let right_imp = ImpositionOptions::new(ImpositionMode::Booklet)
        .with_binding(BindingSide::Right)
        .with_creep_mm(creep_mm);
    let imposed_right = impose_fragment_tree(&raw_tree, &right_imp);
    assert_eq!(imposed_right.pages.len(), 4);
    assert!(find_marker_x(&imposed_right.pages[0], "MARKER-P1").unwrap() < slot_w);
    assert!(find_marker_x(&imposed_right.pages[1], "MARKER-P2").unwrap() > slot_w);
    assert!(find_marker_x(&imposed_right.pages[2], "MARKER-P3").unwrap() < slot_w);
    assert!(find_marker_x(&imposed_right.pages[2], "MARKER-P6").unwrap() > slot_w);
    assert!(find_marker_x(&imposed_right.pages[3], "MARKER-P5").unwrap() < slot_w);
    assert!(find_marker_x(&imposed_right.pages[3], "MARKER-P4").unwrap() > slot_w);

    let prepress_right = PrepressOptions::new()
        .with_imposition(right_imp)
        .with_strict_preflight(true);
    let (_t2, pdf_right) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress_right,
    )
    .expect("strict PDF/X-4 right-bound booklet should succeed");
    assert!(audit_pdfx4_bytes(&pdf_right).is_empty());
    assert_eq!(Pdf::new(Arc::new(pdf_right)).unwrap().pages().len(), 4);
}

#[test]
fn spread_imposition_with_spine_width_and_wraparound_cover() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    // Wrap-around cover (2 pages: Back Cover + Front Cover) with a 10mm spine.
    let cover_html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  @page {
    size: A5;
    margin: 15mm;
    bleed: 3mm;
    marks: japanese;
    background-color: device-cmyk(0.05, 0.0, 0.0, 0.0);
  }
  section { break-after: page; }
  section:last-child { break-after: auto; }
  h1 { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 14pt; }
</style>
</head>
<body>
  <section><h1 id="back">BACK-COVER</h1></section>
  <section><h1 id="front">FRONT-COVER</h1></section>
</body>
</html>"#;

    let doc = prepare_document(cover_html, &[]);
    let raw_tree = paginate_document(&doc, &fonts).unwrap();
    assert_eq!(raw_tree.pages.len(), 2);
    let slot_w = raw_tree.pages[0].size.width_pt;
    let spine_mm = 10.0_f32;
    let spine_pt = spine_mm * MM_TO_PT;

    let cover_imp = ImpositionOptions::new(ImpositionMode::Spread)
        .with_binding(BindingSide::Left)
        .with_first_page_alone(false)
        .with_spine_width_mm(spine_mm);
    let imposed = impose_fragment_tree(&raw_tree, &cover_imp);
    assert_eq!(imposed.pages.len(), 1);
    let sheet = &imposed.pages[0];
    assert!((sheet.size.width_pt - (2.0 * slot_w + spine_pt)).abs() < 0.05);
    assert_eq!(sheet.fold_marks_x_pt.len(), 2);
    assert!((sheet.fold_marks_x_pt[0] - slot_w).abs() < 0.05);
    assert!((sheet.fold_marks_x_pt[1] - (slot_w + spine_pt)).abs() < 0.05);
    // Outlines and anchors must be remapped to sheet 0.
    assert_eq!(imposed.outlines.len(), 2);
    assert!(imposed.outlines.iter().all(|o| o.page_index == 0));
    assert_eq!(imposed.anchors.get("front").unwrap().page_index, 0);

    // Verify spine bleed clipping rects are emitted cleanly at left hinge and right hinge.
    let clips: Vec<_> = sheet
        .items
        .iter()
        .filter_map(|ti| match ti.item {
            DrawItem::ClipPush { rect, .. } => Some(rect),
            _ => None,
        })
        .collect();
    assert!(clips.len() >= 2);
    assert!(((clips[0].x + clips[0].w) - slot_w).abs() < 0.05);
    assert!((clips[1].x - (slot_w + spine_pt)).abs() < 0.05);

    let opts = PdfOptions {
        title: Some("Wrap-Around Cover Spread".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new()
        .with_imposition(cover_imp)
        .with_strict_preflight(true);
    let (_t, pdf_bytes) = render_html_to_pdf_with_prepress(
        cover_html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("wrap-around cover spread PDF/X-4 should succeed");
    assert!(audit_pdfx4_bytes(&pdf_bytes).is_empty());
    let pm = rasterize_page(&pdf_bytes, 0, 0.75);
    assert!(count_non_white_pixels(&pm) > 500);

    // Also verify default Spread (`first_page_alone = true`) on 4 pages: [P1], [P2|P3], [P4] (Left)
    // and [P1], [P3|P2], [P4] (Right).
    let four_html = r#"<!doctype html><html><head><meta charset="utf-8"><style>
      @page { size: A5; margin: 15mm; }
      section { break-after: page; } section:last-child { break-after: auto; }
    </style></head><body>
      <section><p>S-P1</p></section><section><p>S-P2</p></section>
      <section><p>S-P3</p></section><section><p>S-P4</p></section>
    </body></html>"#;
    let four_tree = paginate_document(&prepare_document(four_html, &[]), &fonts).unwrap();
    assert_eq!(four_tree.pages.len(), 4);

    let spread_left =
        impose_fragment_tree(&four_tree, &ImpositionOptions::new(ImpositionMode::Spread));
    assert_eq!(spread_left.pages.len(), 3);
    assert!((spread_left.pages[0].size.width_pt - slot_w).abs() < 0.05);
    assert!((spread_left.pages[1].size.width_pt - 2.0 * slot_w).abs() < 0.05);
    assert!((spread_left.pages[2].size.width_pt - slot_w).abs() < 0.05);

    let spread_right = impose_fragment_tree(
        &four_tree,
        &ImpositionOptions::new(ImpositionMode::Spread).with_binding(BindingSide::Right),
    );
    assert_eq!(spread_right.pages.len(), 3);
    let mid_p2_x = spread_right.pages[1]
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun { x, text, .. } if text.contains("S-P2") => Some(*x),
            _ => None,
        })
        .unwrap();
    let mid_p3_x = spread_right.pages[1]
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun { x, text, .. } if text.contains("S-P3") => Some(*x),
            _ => None,
        })
        .unwrap();
    assert!(mid_p3_x < slot_w && mid_p2_x > slot_w);
}

#[test]
fn vertical_writing_preserves_cmyk_spot_overprint_and_ocg_layers() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; bleed: 3mm; marks: japanese; }
  html { writing-mode: vertical-rl; }
  h1 { color: device-cmyk(80%, 20%, 0%, 10%); font-size: 16pt; }
  p { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
  .brand-spot {
    color: spot("DIC 156", 100%, device-cmyk(0%, 85%, 90%, 0%));
    -sorane-overprint: fill;
  }
  .varnish-inline {
    -sorane-processing-step: varnish;
    color: spot("SpotVarnish", 100%, device-cmyk(20%, 0%, 0%, 0%));
  }
  .tcy { text-combine-upright: all; color: device-cmyk(0%, 100%, 100%, 0%); }
</style>
</head>
<body>
  <h1>縦書き商業印刷テスト</h1>
  <p><ruby>日本語<rt>にほんご</rt></ruby>の<span class="tcy">25</span>年、<span class="brand-spot">特色文字</span>と<span class="varnish-inline">ニス層</span>を検証する。</p>
</body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Vertical Prepress Proof".to_owned()),
        lang: Some("ja".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new()
        .with_color_bars(true)
        .with_page_info(true)
        .with_strict_preflight(true);

    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("vertical-rl PDF/X-4 with CMYK, spot, overprint, and OCG should succeed");

    let report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(report.passed, "expected pass, got {:?}", report.findings);
    assert!(
        !report.findings.iter().any(|f| f.code == "PF-04"),
        "vertical CMYK/Spot colors must NOT downgrade to sRGB (unexpected PF-04): {:?}",
        report.findings
    );
    assert!(
        report.spot_colorants.iter().any(|s| s == "DIC 156"),
        "missing DIC 156 spot colorant in vertical text: {:?}",
        report.spot_colorants
    );
    assert!(
        report.spot_colorants.iter().any(|s| s == "SpotVarnish"),
        "missing SpotVarnish spot colorant in vertical text: {:?}",
        report.spot_colorants
    );
    assert!(
        report.processing_steps.iter().any(|s| s == "Varnish"),
        "missing Varnish ISO 19593-1 processing step in vertical text: {:?}",
        report.processing_steps
    );
    assert!(
        audit_pdfx4_bytes(&pdf_bytes).is_empty(),
        "PDF/X-4 audit failed: {:?}",
        audit_pdfx4_bytes(&pdf_bytes)
    );
    assert!(pdf_contains(&pdf_bytes, b"/DeviceCMYK"));
    assert!(!pdf_contains(&pdf_bytes, b"/DeviceRGB"));
    assert!(pdf_contains(&pdf_bytes, b"/OP false /op true /OPM 1"));
    assert!(pdf_contains(&pdf_bytes, b"/GTS_ProcStepsGroup /Varnish"));

    let pm = rasterize_page(&pdf_bytes, 0, 1.0);
    assert!(count_non_white_pixels(&pm) > 500);
}

#[test]
fn webpub_and_wasm_options_wire_prepress_imposition_and_preflight() {
    use sorane_typeset::{
        wasm::parse_pdf_options_metadata_and_prepress_json,
        webpub::{WebPubLink, WebPubManifest, render_webpub_chapters_to_pdf_with_prepress},
    };

    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let shared_css = r#"
      @page { size: A5; margin: 14mm; bleed: 3mm; marks: japanese; }
      html { writing-mode: vertical-rl; }
      h1 { color: device-cmyk(85%, 20%, 0%, 10%); font-size: 14pt; }
      p { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
    "#;
    let manifest = WebPubManifest {
        name: Some("縦書き小冊子".to_owned()),
        in_language: Some("ja".to_owned()),
        reading_progression: Some("rtl".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "ch1.html".to_owned(),
                name: Some("第一章".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch2.html".to_owned(),
                name: Some("第二章".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch3.html".to_owned(),
                name: Some("第三章".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch4.html".to_owned(),
                name: Some("奥付".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        resources: Vec::new(),
        prepress: None,
    };
    let chapters = vec![
        (
            "ch1.html".to_owned(),
            "<!doctype html><html><body><h1>第一章</h1><p>表紙および導入。</p></body></html>"
                .to_owned(),
        ),
        (
            "ch2.html".to_owned(),
            "<!doctype html><html><body><h1>第二章</h1><p>本文の縦書き組版。</p></body></html>"
                .to_owned(),
        ),
        (
            "ch3.html".to_owned(),
            "<!doctype html><html><body><h1>第三章</h1><p>商業印刷の検証。</p></body></html>"
                .to_owned(),
        ),
        (
            "ch4.html".to_owned(),
            "<!doctype html><html><body><h1>奥付</h1><p>初版第一刷。</p></body></html>".to_owned(),
        ),
    ];

    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc.clone()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let prepress = PrepressOptions::new()
        .with_marks_style(MarkStyle::Japanese)
        .with_color_bars(true)
        .with_page_info(true)
        .with_imposition(
            ImpositionOptions::new(ImpositionMode::Booklet)
                .with_binding(BindingSide::Right)
                .with_creep_mm(0.8),
        )
        .with_strict_preflight(true);

    let (tree, pdf_bytes) = render_webpub_chapters_to_pdf_with_prepress(
        &manifest,
        &chapters,
        &[shared_css],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &prepress,
    )
    .expect("WebPub booklet PDF/X-4 should succeed");

    assert_eq!(tree.pages.len(), 4);
    let report = preflight_pdf(&tree, &pdf_bytes, &opts, &prepress);
    assert!(
        report.passed,
        "expected clean WebPub preflight: {:?}",
        report.findings
    );
    assert_eq!(report.page_count, 2);
    assert!(
        !report.findings.iter().any(|f| f.code == "PF-04"),
        "WebPub vertical CMYK chapters must not emit PF-04: {:?}",
        report.findings
    );
    assert!(audit_pdfx4_bytes(&pdf_bytes).is_empty());
    assert!(pdf_contains(&pdf_bytes, b"/Separation"));
    assert_eq!(Pdf::new(Arc::new(pdf_bytes)).unwrap().pages().len(), 2);

    // Verify WASM JSON option parser accepts nested `prepress` and `imposition` fields.
    let icc_b64 = encode_base64(&icc);
    let wasm_json = format!(
        r#"{{
            "title": "WASM Prepress Proof",
            "standard": "pdf-x4",
            "cmyk_profile_base64": "{icc_b64}",
            "output_intent_name": "Japan Color 2001 Coated",
            "prepress": {{
                "marks_style": "japanese",
                "color_bars": true,
                "page_info": true,
                "overprint_black_text": true,
                "overprint_black_max_size_pt": 11.0,
                "strict_preflight": true,
                "imposition": {{
                    "mode": "booklet",
                    "binding": "right",
                    "creep_pt": 2.5
                }}
            }}
        }}"#
    );
    let (parsed_opts, _meta, parsed_prepress) =
        parse_pdf_options_metadata_and_prepress_json(Some(&wasm_json))
            .expect("WASM prepress JSON should parse cleanly");
    assert_eq!(parsed_opts.standard, PdfStandard::PdfX4);
    assert_eq!(parsed_prepress.marks_style, Some(MarkStyle::Japanese));
    assert!(parsed_prepress.color_bars);
    assert!(parsed_prepress.page_info);
    assert!(parsed_prepress.strict_preflight);
    assert!((parsed_prepress.overprint_black_max_size_pt - 11.0).abs() < 0.01);
    let imp = parsed_prepress.imposition.expect("imposition parsed");
    assert_eq!(imp.mode, ImpositionMode::Booklet);
    assert_eq!(imp.binding, BindingSide::Right);
    assert!((imp.creep_pt - 2.5).abs() < 0.01);
}

#[test]
fn pdf_page_labels_synchronize_frontmatter_roman_and_main_decimal() {
    let fonts = load_test_fonts();
    let icc = make_minimal_cmyk_icc(b"prtr", 2, 1);

    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 16mm; @bottom-center { content: counter(page); font-size: 9pt; } }
  @page front { @bottom-center { content: counter(page, lower-roman); font-size: 9pt; } }
  @page app { @bottom-center { content: counter(page, upper-alpha); font-size: 9pt; } }
  .front { page: front; }
  .front-p2 { page: front; break-before: page; }
  .main { break-before: page; counter-reset: page 1; }
  .main-p2 { break-before: page; }
  .appendix { page: app; break-before: page; counter-reset: page 1; }
  p { color: device-cmyk(0%, 0%, 0%, 100%); font-size: 10pt; }
</style>
</head>
<body>
  <section class="front"><p>Preface (page i)</p></section>
  <section class="front-p2"><p>Contents (page ii)</p></section>
  <section class="main"><p>Chapter 1 (page 1)</p></section>
  <section class="main-p2"><p>Chapter 2 (page 2)</p></section>
  <section class="appendix"><p>Appendix A (page A)</p></section>
</body>
</html>"#;

    let opts_x4 = PdfOptions {
        title: Some("PageLabels Book".to_owned()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc.clone()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..Default::default()
    };
    let (tree, pdf_x4) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts_x4,
        &PdfMetadata::default(),
        &PrepressOptions::new().with_strict_preflight(true),
    )
    .expect("PDF/X-4 with /PageLabels should succeed");

    assert_eq!(tree.pages.len(), 5);
    assert_eq!(
        tree.pages[0].page_counter_style.as_deref(),
        Some("lower-roman")
    );
    assert_eq!(tree.pages[0].display_page_number, 1);
    assert_eq!(
        tree.pages[1].page_counter_style.as_deref(),
        Some("lower-roman")
    );
    assert_eq!(tree.pages[1].display_page_number, 2);
    assert_eq!(tree.pages[2].page_counter_style, None);
    assert_eq!(tree.pages[2].display_page_number, 1);
    assert_eq!(tree.pages[3].display_page_number, 2);
    assert_eq!(
        tree.pages[4].page_counter_style.as_deref(),
        Some("upper-alpha")
    );
    assert_eq!(tree.pages[4].display_page_number, 1);

    assert!(
        pdf_contains(&pdf_x4, b"/PageLabels"),
        "expected /Catalog /PageLabels tree in PDF/X-4 output"
    );
    assert!(
        pdf_contains(&pdf_x4, b"/S /r") || pdf_contains(&pdf_x4, b"/S/r"),
        "expected lowercase Roman (/S /r) page label for front matter"
    );
    assert!(
        pdf_contains(&pdf_x4, b"/S /D") || pdf_contains(&pdf_x4, b"/S/D"),
        "expected Arabic decimal (/S /D) page label for main matter"
    );
    assert!(
        pdf_contains(&pdf_x4, b"/S /A") || pdf_contains(&pdf_x4, b"/S/A"),
        "expected uppercase Alpha (/S /A) page label for appendix"
    );
    assert!(
        audit_pdfx4_bytes(&pdf_x4).is_empty(),
        "PDF/X-4 audit failed with /PageLabels: {:?}",
        audit_pdfx4_bytes(&pdf_x4)
    );
    assert_eq!(Pdf::new(Arc::new(pdf_x4)).unwrap().pages().len(), 5);

    // Also verify Default and PDF/A-2b outputs include /PageLabels cleanly.
    let (_t_def, pdf_def) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &PdfOptions {
            title: Some("PageLabels Book".to_owned()),
            standard: PdfStandard::Default,
            ..Default::default()
        },
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("Default PDF with /PageLabels should succeed");
    assert!(pdf_contains(&pdf_def, b"/PageLabels"));

    let (_t2, pdf_a2b) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &PdfOptions {
            title: Some("PageLabels Book".to_owned()),
            standard: PdfStandard::PdfA2b,
            cmyk_profile: Some(icc),
            ..Default::default()
        },
        &PdfMetadata::default(),
        &PrepressOptions::new(),
    )
    .expect("PDF/A-2b with /PageLabels should succeed");
    assert!(pdf_contains(&pdf_a2b, b"/PageLabels"));
}
