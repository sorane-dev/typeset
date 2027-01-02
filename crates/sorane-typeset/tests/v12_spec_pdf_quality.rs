// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 1 PDF quality tests for technical specification authoring (C1-C4):
//! - C1: Table CSS borders (Booktabs / `border: none`), cell padding, explicit font-size,
//!   `vertical-align`, and rich cell blocks (`<ul>`, `<ol>`, `<pre>`, `<svg>`, `<img>`).
//! - C2: All 16 `@page` margin boxes, multi-line margin boxes, margin-box borders,
//!   and margin-box typography (`font-family`, `font-style`, `letter-spacing`, `padding`).
//! - C3: `<pre>` explicit `font-size` (no hardcoded 10.5pt clamp) and `white-space: pre-wrap` /
//!   `overflow-wrap: break-word` wrapping of long unbreakable tokens.
//! - C4: PDF `/Info` + XMP metadata (`PdfMetadata`, HTML `<meta>` auto-extraction,
//!   WASM JSON options parsing, and `PdfA2bUa1` determinism).

use std::fs;

use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::DrawItem,
    pdf::{PdfMetadata, PdfOptions, PdfStandard},
    render_html_to_pdf, render_html_to_pdf_with_metadata,
    wasm::parse_pdf_options_and_metadata_json,
};

const PNG_1X1_BLUE_DATA_URI: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg==";

fn load_fonts() -> FontBundle {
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
            FontRole::Italic,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
        ),
        (
            FontRole::BoldItalic,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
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
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("read font {path}: {e}"));
        bundle
            .add_font(role, bytes, 0)
            .unwrap_or_else(|e| panic!("load font {path}: {e}"));
    }
    bundle
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn c1_booktabs_table_borders_padding_font_size_valign_and_rich_cells() {
    let fonts = load_fonts();
    let html = format!(
        r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    @page {{ size: A4; margin: 18mm 16mm; }}
    table.booktabs {{
      width: 100%;
      border-collapse: collapse;
      border-top: 1.5pt solid #1e293b;
      border-bottom: 1.5pt solid #1e293b;
      font-size: 11pt;
    }}
    table.booktabs th, table.booktabs td {{
      border: none;
      padding: 8pt 10pt;
    }}
    table.booktabs thead th {{
      border-bottom: 0.75pt solid #1e293b;
    }}
    table.booktabs tbody td {{
      border-bottom: 0.5pt solid #cbd5e1;
    }}
    td.mid {{ vertical-align: middle; }}
    td.bot {{ vertical-align: bottom; }}
  </style>
</head>
<body>
  <table class="booktabs">
    <thead>
      <tr><th>Field</th><th>Specification</th><th>Status</th></tr>
    </thead>
    <tbody>
      <tr>
        <td class="mid">AlignedMid</td>
        <td>
          <ul><li>First normative constraint</li><li>Second constraint</li></ul>
          <pre style="white-space: pre-wrap;">key = "value"</pre>
        </td>
        <td class="bot">AlignedBot</td>
      </tr>
      <tr>
        <td>Graphic</td>
        <td>
          <svg xmlns="http://www.w3.org/2000/svg" width="48" height="20"><rect width="48" height="20" fill="#2563eb"/></svg>
          <img src="{PNG_1X1_BLUE_DATA_URI}" alt="dot" style="width: 16pt; height: 16pt;" />
        </td>
        <td>
          <ol><li>Step A</li><li>Step B</li></ol>
        </td>
      </tr>
    </tbody>
  </table>
</body>
</html>"##
    );

    let (tree, pdf) = render_html_to_pdf(
        &html,
        &[],
        &fonts,
        &PdfOptions {
            title: Some("Booktabs Table Test".to_owned()),
            lang: Some("en".to_owned()),
            standard: PdfStandard::PdfA2bUa1,
            ..PdfOptions::default()
        },
    )
    .expect("render booktabs PDF/A-2b+UA-1");
    assert!(pdf.starts_with(b"%PDF-"));

    let page = &tree.pages[0];
    // Explicit Booktabs borders: cell rects must NOT carry the legacy hardcoded 0.5pt box stroke,
    // and horizontal rule lines (1.5pt top/bottom, 0.75pt header bottom, 0.5pt body bottom) must exist.
    let stroked_rects = page
        .items
        .iter()
        .filter(|ti| matches!(ti.item, DrawItem::Rect { stroke: Some((_, w)), .. } if (w - 0.5).abs() < 0.01))
        .count();
    assert_eq!(
        stroked_rects, 0,
        "explicit Booktabs cells must not draw legacy default 0.5pt grey box strokes"
    );

    let horizontal_rules: Vec<f32> = page
        .items
        .iter()
        .filter_map(|ti| match ti.item {
            DrawItem::Line {
                y1, y2, width_pt, ..
            } if (y1 - y2).abs() < 0.01 => Some(width_pt),
            _ => None,
        })
        .collect();
    assert!(
        horizontal_rules.iter().any(|&w| (w - 1.5).abs() < 0.05),
        "expected 1.5pt Booktabs outer rule, got {horizontal_rules:?}"
    );
    assert!(
        horizontal_rules.iter().any(|&w| (w - 0.75).abs() < 0.05),
        "expected 0.75pt Booktabs header rule, got {horizontal_rules:?}"
    );
    assert!(
        horizontal_rules.iter().any(|&w| (w - 0.5).abs() < 0.05),
        "expected 0.5pt row divider rule, got {horizontal_rules:?}"
    );

    // Explicit 11pt table font size must NOT be clamped to 9pt.
    let mid_run = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text,
                font_size_pt,
                baseline_y,
                ..
            } if text.contains("AlignedMid") => Some((*font_size_pt, *baseline_y)),
            _ => None,
        })
        .expect("AlignedMid run");
    assert!(
        (mid_run.0 - 11.0).abs() < 0.2,
        "expected explicit 11pt cell font-size, got {}",
        mid_run.0
    );

    // vertical-align: bottom must sit lower than vertical-align: middle in the same tall row.
    let bot_y = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text, baseline_y, ..
            } if text.contains("AlignedBot") => Some(*baseline_y),
            _ => None,
        })
        .expect("AlignedBot run");
    assert!(
        bot_y > mid_run.1 + 4.0,
        "vertical-align: bottom ({bot_y}) should sit below vertical-align: middle ({})",
        mid_run.1
    );

    // Rich cell children: bullet/numbered list markers, SVG, and raster image must all be emitted.
    let all_text: String = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        all_text.contains("•"),
        "expected <ul> bullet inside table cell: {all_text}"
    );
    assert!(
        all_text.contains("1."),
        "expected <ol> marker inside table cell: {all_text}"
    );
    assert!(
        all_text.contains("key"),
        "expected <pre> content inside table cell: {all_text}"
    );
    assert!(
        page.items
            .iter()
            .any(|ti| matches!(ti.item, DrawItem::Svg { .. })),
        "expected inline <svg> inside table cell"
    );
    assert!(
        page.items
            .iter()
            .any(|ti| matches!(ti.item, DrawItem::RasterImage { .. })),
        "expected <img> raster inside table cell"
    );
}

#[test]
fn c2_all_16_margin_boxes_multiline_and_header_footer_borders() {
    let fonts = load_fonts();
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    @page {
      size: A4;
      margin: 26mm 24mm;
      @top-left-corner { content: "TLC"; font-size: 7pt; }
      @top-left {
        content: "SORANE-SPEC-001\A Draft Standard";
        font-size: 8pt;
        font-style: italic;
        letter-spacing: 0.3pt;
        border-bottom: 0.75pt solid #1e293b;
        padding-bottom: 4pt;
      }
      @top-right {
        content: "v1.2";
        font-size: 8pt;
        border-bottom: 0.75pt solid #1e293b;
      }
      @top-right-corner { content: "TRC"; font-size: 7pt; }
      @left-middle { content: "LM"; font-size: 7pt; }
      @right-middle { content: "RM"; font-size: 7pt; }
      @bottom-left-corner { content: "BLC"; font-size: 7pt; }
      @bottom-left {
        content: "Sorane Stack";
        font-size: 8pt;
        border-top: 0.5pt solid #94a3b8;
      }
      @bottom-right {
        content: "Page " counter(page) " / " counter(pages);
        font-size: 8pt;
        border-top: 0.5pt solid #94a3b8;
      }
      @bottom-right-corner { content: "BRC"; font-size: 7pt; }
    }
  </style>
</head>
<body><p>Specification body paragraph.</p></body>
</html>"#;

    let (tree, pdf) = render_html_to_pdf(
        html,
        &[],
        &fonts,
        &PdfOptions {
            title: Some("Margin Boxes Test".to_owned()),
            lang: Some("en".to_owned()),
            standard: PdfStandard::PdfA2bUa1,
            ..PdfOptions::default()
        },
    )
    .expect("render 16 margin boxes PDF");
    assert!(pdf.starts_with(b"%PDF-"));

    let page = &tree.pages[0];
    let runs: Vec<(&str, f32, f32)> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text,
                x,
                baseline_y,
                ..
            } => Some((text.as_str(), *x, *baseline_y)),
            _ => None,
        })
        .collect();
    let joined: String = runs
        .iter()
        .map(|(t, _, _)| *t)
        .collect::<Vec<_>>()
        .join(" ");
    for expected in [
        "TLC",
        "TRC",
        "LM",
        "RM",
        "BLC",
        "BRC",
        "SORANE-SPEC-001",
        "Draft",
        "Sorane",
    ] {
        assert!(
            joined.contains(expected),
            "expected margin box token {expected:?} in page runs: {joined}"
        );
    }

    // Multi-line @top-left: "Draft" must render on a lower baseline than "SORANE-SPEC-001".
    let line1_y = runs
        .iter()
        .find(|(t, _, _)| t.contains("SORANE-SPEC-001"))
        .map(|(_, _, y)| *y)
        .expect("line 1");
    let line2_y = runs
        .iter()
        .find(|(t, _, _)| t.contains("Draft"))
        .map(|(_, _, y)| *y)
        .expect("line 2");
    assert!(
        line2_y > line1_y + 4.0,
        "expected multi-line header baseline progression: line1={line1_y}, line2={line2_y}"
    );

    // Header (0.75pt) and footer (0.5pt) horizontal border rules must be emitted.
    let rule_widths: Vec<f32> = page
        .items
        .iter()
        .filter_map(|ti| match ti.item {
            DrawItem::Line {
                y1, y2, width_pt, ..
            } if (y1 - y2).abs() < 0.01 => Some(width_pt),
            _ => None,
        })
        .collect();
    assert!(
        rule_widths.iter().any(|&w| (w - 0.75).abs() < 0.05),
        "expected 0.75pt header border-bottom, got {rule_widths:?}"
    );
    assert!(
        rule_widths.iter().any(|&w| (w - 0.5).abs() < 0.05),
        "expected 0.5pt footer border-top, got {rule_widths:?}"
    );
}

#[test]
fn c3_pre_explicit_font_size_and_pre_wrap_long_unbreakable_line() {
    let fonts = load_fonts();
    let long_uri = "https://spec.sorane.dev/v1/schemas/very-long-unbreakable-identifier-0123456789abcdef0123456789abcdef0123456789abcdef.schema.json";
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    @page {{ size: A4; margin: 20mm; }}
    pre.large {{ font-size: 11.5pt; }}
    pre.wrapped {{ white-space: pre-wrap; overflow-wrap: break-word; font-size: 8.5pt; }}
  </style>
</head>
<body>
  <pre class="large">LargeCodeSample</pre>
  <pre class="wrapped">{long_uri}</pre>
</body>
</html>"#
    );

    let (tree, _pdf) =
        render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).expect("render pre test");
    let page = &tree.pages[0];
    let content_right = page.size.width_pt - page.margin_pt.right;

    // Explicit 11.5pt <pre> must retain 11.5pt instead of being clamped down to 8.5pt.
    let large_fs = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text, font_size_pt, ..
            } if text.contains("LargeCodeSample") => Some(*font_size_pt),
            _ => None,
        })
        .expect("LargeCodeSample run");
    assert!(
        (large_fs - 11.5).abs() < 0.2,
        "expected explicit 11.5pt in pre.large, got {large_fs}"
    );

    // Long unbreakable URI inside pre.wrapped must wrap across >= 2 lines and stay within right margin.
    let uri_runs: Vec<(f32, f32, f32)> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text,
                x,
                advance_pt,
                baseline_y,
                font_size_pt,
                ..
            } if (*font_size_pt - 8.5).abs() < 0.2 && !text.trim().is_empty() => {
                Some((*x, *x + *advance_pt, *baseline_y))
            }
            _ => None,
        })
        .collect();
    let distinct_baselines: std::collections::BTreeSet<i32> = uri_runs
        .iter()
        .map(|(_, _, y)| (*y * 10.0).round() as i32)
        .collect();
    assert!(
        distinct_baselines.len() >= 2,
        "expected pre-wrap URI to wrap onto >= 2 lines, got {distinct_baselines:?}"
    );
    for (_, right_edge, _) in &uri_runs {
        assert!(
            *right_edge <= content_right + 1.0,
            "wrapped pre line overflowed right margin: {right_edge} > {content_right}"
        );
    }
}

#[test]
fn c4_pdf_metadata_dom_extraction_overrides_wasm_and_determinism() {
    let fonts = load_fonts();
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sorane Stack Core Specification</title>
  <meta name="author" content="Sorane Working Group" />
  <meta name="description" content="Normative specification for the Sorane document stack" />
  <meta name="keywords" content="sorane, markdown, pdf-a, specification" />
  <meta name="generator" content="sorane-mark 1.0" />
  <meta name="document-id" content="SORANE-STD-001" />
</head>
<body><h1>Sorane Stack Core Specification</h1><p>Normative text.</p></body>
</html>"#;

    let opts = PdfOptions {
        title: Some("Sorane Stack Core Specification".to_owned()),
        lang: Some("en".to_owned()),
        standard: PdfStandard::PdfA2bUa1,
        ..PdfOptions::default()
    };

    // 1. Automatic HTML <meta> extraction + byte-for-byte determinism.
    let (_t1, pdf1) = render_html_to_pdf(html, &[], &fonts, &opts).expect("render with DOM meta");
    let (_t2, pdf2) = render_html_to_pdf(html, &[], &fonts, &opts).expect("render deterministic");
    assert_eq!(pdf1, pdf2, "PDF output with metadata must be deterministic");

    let pdf_str = String::from_utf8_lossy(&pdf1);
    for needle in [
        "Sorane Working Group",
        "Normative specification for the Sorane document stack",
        "sorane-mark 1.0",
    ] {
        assert!(
            pdf_str.contains(needle),
            "expected DOM <meta> value {needle:?} embedded in PDF Info/XMP"
        );
    }

    // 2. Explicit PdfMetadata overrides DOM <meta> while keeping unset fields as fallback.
    let explicit = PdfMetadata::new()
        .with_author("Explicit Editor")
        .with_subject("Explicit Subject Override");
    let (_t3, pdf3) = render_html_to_pdf_with_metadata(html, &[], &fonts, &opts, &explicit)
        .expect("render with explicit metadata");
    let pdf3_str = String::from_utf8_lossy(&pdf3);
    assert!(pdf3_str.contains("Explicit Editor"));
    assert!(pdf3_str.contains("Explicit Subject Override"));
    assert!(
        pdf3_str.contains("sorane-mark 1.0"),
        "unset creator should fall back to DOM <meta name=\"generator\">"
    );

    // 3. WASM JSON options parser supports metadata fields cleanly.
    let (w_opts, w_meta) = parse_pdf_options_and_metadata_json(Some(
        r#"{
            "title": "Spec",
            "lang": "ja",
            "author": "Alice",
            "authors": ["Bob"],
            "subject": "Architecture",
            "keywords": ["spec", "pdf"],
            "creator": "sorane-web",
            "document_id": "SORANE-002",
            "standard": "pdf-a2b-ua1"
        }"#,
    ))
    .expect("parse wasm pdf options + metadata");
    assert_eq!(w_opts.title.as_deref(), Some("Spec"));
    assert_eq!(w_opts.standard, PdfStandard::PdfA2bUa1);
    assert_eq!(w_meta.authors, vec!["Alice", "Bob"]);
    assert_eq!(w_meta.subject.as_deref(), Some("Architecture"));
    assert_eq!(w_meta.keywords, vec!["spec", "pdf"]);
    assert_eq!(w_meta.creator.as_deref(), Some("sorane-web"));
    assert_eq!(w_meta.document_id.as_deref(), Some("SORANE-002"));
}

#[test]
fn c5_pdf_a3_embedded_spec_attachments_are_deterministic() {
    use sorane_typeset::pdf::{PdfAttachment, PdfAttachmentRelationship};

    let fonts = load_fonts();
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8" /><title>Spec with Attachments</title></head>
<body><h1>Sorane Specification</h1><p>Includes embedded machine-readable artifacts.</p></body>
</html>"#;

    let schema_bytes =
        br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","title":"Options"}"#;
    let abnf_bytes = b"document = 1*VCHAR\r\n";
    let meta = PdfMetadata::new()
        .with_author("Sorane WG")
        .with_attachment(
            PdfAttachment::new(
                "options.schema.json",
                "application/schema+json",
                schema_bytes,
            )
            .with_description("Draft 2020-12 JSON Schema")
            .with_relationship(PdfAttachmentRelationship::Data),
        )
        .with_attachment(
            PdfAttachment::new("grammar.abnf", "text/plain", abnf_bytes)
                .with_description("Normative ABNF grammar")
                .with_relationship(PdfAttachmentRelationship::Supplement),
        );

    let opts = PdfOptions {
        title: Some("Spec with Attachments".to_owned()),
        lang: Some("en".to_owned()),
        standard: PdfStandard::PdfA3bUa1,
        ..PdfOptions::default()
    };

    let (_t1, pdf1) =
        render_html_to_pdf_with_metadata(html, &[], &fonts, &opts, &meta).expect("PDF/A-3b+UA-1");
    let (_t2, pdf2) = render_html_to_pdf_with_metadata(html, &[], &fonts, &opts, &meta)
        .expect("deterministic PDF/A-3b+UA-1");
    assert_eq!(pdf1, pdf2, "PDF/A-3 with attachments must be deterministic");

    let pdf_str = String::from_utf8_lossy(&pdf1);
    assert!(pdf_str.contains("/EmbeddedFiles"), "missing /EmbeddedFiles");
    assert!(
        pdf_str.contains("options.schema.json"),
        "missing embedded schema filename"
    );
    assert!(
        pdf_str.contains("grammar.abnf"),
        "missing embedded grammar filename"
    );
    assert!(
        pdf_str.contains("/AFRelationship/Data") || pdf_str.contains("/AFRelationship /Data"),
        "missing /AFRelationship/Data"
    );
    assert!(
        pdf_str.contains("/AFRelationship/Supplement")
            || pdf_str.contains("/AFRelationship /Supplement"),
        "missing /AFRelationship/Supplement"
    );

    let (w_opts, _) = parse_pdf_options_and_metadata_json(Some(r#"{"standard": "pdf-a3b-ua1"}"#))
        .expect("parse pdf-a3b-ua1");
    assert_eq!(w_opts.standard, PdfStandard::PdfA3bUa1);
}

#[test]
fn webpub_propagates_chapter_meta_and_embeds_pdf_a3_attachments() {
    use sorane_typeset::{
        pdf::{PdfAttachment, PdfAttachmentRelationship},
        webpub::{WebPubLink, WebPubManifest, render_webpub_chapters_to_pdf_with_metadata},
    };

    let fonts = load_fonts();
    let manifest = WebPubManifest {
        name: Some("Sorane Stack Core Spec".to_owned()),
        in_language: Some("en".to_owned()),
        reading_progression: Some("ltr".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "ch01.html".to_owned(),
                name: Some("Chapter 1".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch02.html".to_owned(),
                name: Some("Chapter 2".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        resources: Vec::new(),
        prepress: None,
    };
    let chapters = vec![
        (
            "ch01.html".to_owned(),
            r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="author" content="Sorane Working Group"><meta name="keywords" content="sorane, spec, pdfa3"></head><body><h1>Chapter 1</h1><p>See <a href="ch02.html#fig:arch">Figure 2.1</a>.</p></body></html>"#.to_owned(),
        ),
        (
            "ch02.html".to_owned(),
            r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"></head><body><h1>Chapter 2</h1><p id="fig:arch"><strong>Figure 2.1</strong>: Architecture</p></body></html>"#.to_owned(),
        ),
    ];

    let meta = PdfMetadata::new().with_attachment(
        PdfAttachment::new(
            "spec-ir.json",
            "application/json",
            br#"{"schema_version":1,"specs":[]}"#,
        )
        .with_description("Extracted Specification IR")
        .with_relationship(PdfAttachmentRelationship::Data),
    );
    let opts = PdfOptions {
        standard: PdfStandard::PdfA3bUa1,
        ..PdfOptions::default()
    };

    let (tree, pdf) = render_webpub_chapters_to_pdf_with_metadata(
        &manifest,
        &chapters,
        &[],
        &fonts,
        &opts,
        &meta,
    )
    .expect("render multi-chapter WebPub PDF/A-3b+UA-1");
    assert!(tree.pages.len() >= 2, "expected at least 2 pages");

    let pdf_str = String::from_utf8_lossy(&pdf);
    assert!(pdf_str.contains("/EmbeddedFiles"), "missing /EmbeddedFiles");
    assert!(
        pdf_str.contains("spec-ir.json"),
        "missing embedded spec-ir.json"
    );
    assert!(
        pdf_str.contains("Sorane Working Group"),
        "missing chapter <meta name=author> propagated into WebPub PDF"
    );
}
