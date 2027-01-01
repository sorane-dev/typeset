// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for Step 3 editorial typography, CSS GCPM bookmarks, PDF viewer preferences,
//! blend modes, clip paths, and text shadows:
//! 1. PDF `/ViewerPreferences /Direction /R2L` (vertical-rl / right-bound) & `/Catalog /PageLayout`
//! 2. CSS GCPM Level 3 PDF bookmarks (`bookmark-level`, `bookmark-label`, `bookmark-state`)
//! 3. `::first-letter` drop caps (floated L-wrap & raised inline) and `::first-line` styling
//! 4. `list-style-position: inside | outside` (including `list-style` shorthand) and `column-width`
//! 5. `mix-blend-mode` (`/ExtGState /BM`), `clip-path` (`inset`/`circle`/`ellipse`/`polygon`),
//!    `text-shadow` (`Artifact`-tagged vector runs), PDF/X-4 compliance, and byte-identical determinism.

use std::{fs, sync::Arc};

use hayro::hayro_syntax::Pdf;
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::{
        PdfMetadata, PdfOptions, PdfPageLayout, PdfStandard, PreflightSeverity, PrepressOptions,
        audit_pdfx4_bytes,
    },
    prepare_document, render_html_to_pdf_with_prepress,
    style::{BlendMode, WritingMode},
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

fn pdf_contains_bytes(pdf: &[u8], needle: &[u8]) -> bool {
    pdf.windows(needle.len()).any(|w| w == needle)
}

fn pdf_contains_name_pair(pdf: &[u8], key: &[u8], val: &[u8]) -> bool {
    let mut i = 0usize;
    while i + key.len() <= pdf.len() {
        if &pdf[i..i + key.len()] == key {
            let mut j = i + key.len();
            while j < pdf.len() && pdf[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + val.len() <= pdf.len() && &pdf[j..j + val.len()] == val {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[test]
fn vertical_rl_emits_viewer_preferences_r2l_and_page_layout() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>縦書き右綴じ書籍</title>
<style>
  @page { size: A5; margin: 18mm; }
  html, body {
    writing-mode: vertical-rl;
    font-size: 10pt;
    line-height: 1.7;
    color: device-cmyk(0, 0, 0, 1);
  }
  p { margin: 0 0 8pt 0; }
</style>
</head>
<body>
  <h1>第一章　縦組の本文</h1>
  <p>日本語の縦書き書籍では、PDFビューアで見開き表示した際に右から左へページが進む設定が求められる。</p>
</body>
</html>"#;

    // Validate PdfPageLayout parsing for all 6 modes + rejection of invalid mode.
    assert_eq!(
        PdfPageLayout::parse("single-page").unwrap(),
        PdfPageLayout::SinglePage
    );
    assert_eq!(
        PdfPageLayout::parse("one-column").unwrap(),
        PdfPageLayout::OneColumn
    );
    assert_eq!(
        PdfPageLayout::parse("two-column-left").unwrap(),
        PdfPageLayout::TwoColumnLeft
    );
    assert_eq!(
        PdfPageLayout::parse("two-column-right").unwrap(),
        PdfPageLayout::TwoColumnRight
    );
    assert_eq!(
        PdfPageLayout::parse("two-page-left").unwrap(),
        PdfPageLayout::TwoPageLeft
    );
    assert_eq!(
        PdfPageLayout::parse("two-page-right").unwrap(),
        PdfPageLayout::TwoPageRight
    );
    assert!(PdfPageLayout::parse("invalid-layout").is_err());

    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(make_minimal_cmyk_icc()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..PdfOptions::default()
    };
    let meta = PdfMetadata::default().with_page_layout(PdfPageLayout::TwoPageRight);
    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &opts,
        &meta,
        &PrepressOptions::default(),
    )
    .expect("render vertical-rl PDF/X-4");

    assert_eq!(tree.reading_progression, WritingMode::VerticalRl);
    assert!(
        pdf_contains_name_pair(&pdf_bytes, b"/Direction", b"/R2L"),
        "vertical-rl PDF must emit /ViewerPreferences << /Direction /R2L >>"
    );
    assert!(
        pdf_contains_name_pair(&pdf_bytes, b"/PageLayout", b"/TwoPageRight"),
        "PDF catalog must emit /PageLayout /TwoPageRight"
    );

    let parsed = Pdf::new(Arc::new(pdf_bytes.clone())).expect("valid PDF syntax");
    assert_eq!(parsed.pages().len(), tree.pages.len());

    let audit = audit_pdfx4_bytes(&pdf_bytes);
    let errors: Vec<_> = audit
        .iter()
        .filter(|f| f.severity == PreflightSeverity::Error)
        .collect();
    assert!(
        errors.is_empty(),
        "vertical-rl PDF/X-4 with ViewerPreferences & PageLayout must pass audit: {:?}",
        errors
    );
}

#[test]
fn gcpm_bookmarks_level_label_and_state() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>GCPM Bookmarks</title>
<style>
  @page { size: A4; margin: 20mm; }
  body { font-size: 10pt; line-height: 1.5; }
  h1 {
    bookmark-label: "Part: " content(text);
    bookmark-state: closed;
  }
  h2.hidden-bm {
    bookmark-level: none;
  }
  h2.prefixed::before {
    content: "Sec. ";
  }
  h2.prefixed {
    bookmark-label: content(before) content(text);
    bookmark-state: open;
  }
  section.custom-bm {
    bookmark-level: 2;
    bookmark-label: attr(data-bm);
    bookmark-state: open;
  }
</style>
</head>
<body>
  <h1 id="ch1">Introduction</h1>
  <h2 class="hidden-bm">Suppressed Subheading</h2>
  <h2 class="prefixed" id="s1">Overview</h2>
  <section class="custom-bm" id="appendix-note" data-bm="Custom Appendix Section">
    <p>Custom promoted section body.</p>
  </section>
</body>
</html>"#;

    let (tree, pdf_bytes) = render_html_to_pdf_with_prepress(
        html,
        &[],
        &fonts,
        &PdfOptions::default(),
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect("render GCPM bookmarks PDF");

    assert_eq!(
        tree.outlines.len(),
        3,
        "expected 3 bookmarks (h1 + h2.prefixed + section.custom-bm; h2.hidden-bm excluded), got {:?}",
        tree.outlines
    );

    assert_eq!(tree.outlines[0].level, 1);
    assert_eq!(tree.outlines[0].title, "Part: Introduction");
    assert_eq!(tree.outlines[0].open, Some(false));

    assert_eq!(tree.outlines[1].level, 2);
    assert_eq!(tree.outlines[1].title, "Sec. Overview");
    assert_eq!(tree.outlines[1].open, Some(true));

    assert_eq!(tree.outlines[2].level, 2);
    assert_eq!(tree.outlines[2].title, "Custom Appendix Section");
    assert_eq!(tree.outlines[2].open, Some(true));

    // In PDF outlines, a closed parent with 2 visible descendants writes a negative `/Count -2`.
    assert!(
        pdf_contains_bytes(&pdf_bytes, b"/Outlines"),
        "PDF should emit /Outlines"
    );
    assert!(
        pdf_contains_bytes(&pdf_bytes, b"/Count -2"),
        "closed h1 bookmark with 2 children should emit negative /Count -2 in PDF outline"
    );
}

#[test]
fn first_letter_drop_cap_and_first_line_typography() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 20mm; }
  body { font-size: 10pt; line-height: 14pt; color: #111111; }
  p.dropcap { margin: 0 0 12pt 0; }
  p.dropcap::first-letter {
    float: left;
    font-size: 32pt;
    color: #b91c1c;
    margin-right: 4pt;
  }
  p.dropcap::first-line {
    font-weight: 700;
    text-transform: uppercase;
    color: #1e3a8a;
  }
  p.raised::first-letter {
    font-size: 20pt;
    color: #047857;
  }
</style>
</head>
<body>
  <p class="dropcap">Once upon a time in commercial book publishing, carefully proportioned drop caps and small-caps lead-in lines guided the reader gracefully into every opening chapter paragraph across multiple wrapped lines of editorial body text.</p>
  <p class="raised">Second paragraph demonstrates a non-floated raised initial character styled inline.</p>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate dropcap & first-line doc");
    assert_eq!(tree.pages.len(), 1);

    let runs: Vec<(f32, f32, f32, [u8; 3], String)> = tree.pages[0]
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                color,
                text,
                ..
            } => {
                let c = color.to_rgba_fallback();
                Some((
                    *x,
                    *baseline_y,
                    *font_size_pt,
                    [c.r, c.g, c.b],
                    text.clone(),
                ))
            }
            _ => None,
        })
        .collect();

    // 1. Floated drop cap "O" at 32pt in #b91c1c (185, 28, 28).
    let dropcap = runs
        .iter()
        .find(|(_, _, fs, rgb, text)| *fs >= 30.0 && *rgb == [0xb9, 0x1c, 0x1c] && text == "O")
        .expect("expected 32pt red floated drop cap 'O'");

    // 2. First line next to drop cap: indented right of dropcap.x, uppercased, blue (#1e3a8a).
    let first_line_run = runs
        .iter()
        .find(|(x, _, fs, rgb, text)| {
            *fs < 15.0
                && *rgb == [0x1e, 0x3a, 0x8a]
                && *x > dropcap.0 + 10.0
                && text.contains("NCE")
        })
        .expect("expected uppercased blue ::first-line run indented right of drop cap");

    // 3. Collect remaining body lines of paragraph 1 (dark #111111) to verify L-shaped wraparound.
    let mut p1_body_lines: Vec<(f32, f32, String)> = runs
        .iter()
        .filter(|(_, y, fs, rgb, text)| {
            *fs < 15.0
                && *rgb == [0x11, 0x11, 0x11]
                && *y > first_line_run.1
                && !text.contains("econd paragraph")
                && !text.contains("styled inline")
        })
        .map(|(x, y, _, _, t)| (*x, *y, t.clone()))
        .collect();
    p1_body_lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert!(
        p1_body_lines.len() >= 2,
        "expected >= 2 wrapped body lines below first-line, got {:?}",
        p1_body_lines
    );
    // Line 2 is still beside the 32pt drop cap (indented), while the final line wraps back to left margin.
    let line2_x = p1_body_lines[0].0;
    let last_line_x = p1_body_lines.last().unwrap().0;
    assert!(
        line2_x > dropcap.0 + 10.0,
        "line 2 ({line2_x}pt) should still be indented beside drop cap at {}pt",
        dropcap.0
    );
    assert!(
        (last_line_x - dropcap.0).abs() < 2.0,
        "line below drop cap ({last_line_x}pt) should wrap back to left margin ({}pt)",
        dropcap.0
    );

    // 4. Non-floated raised initial "S" at 20pt in #047857 (4, 120, 87).
    assert!(
        runs.iter()
            .any(|(_, _, fs, rgb, text)| *fs >= 19.0 && *rgb == [0x04, 0x78, 0x57] && text == "S"),
        "expected 20pt green inline raised initial 'S'"
    );
}

#[test]
fn list_style_position_inside_vs_outside_and_column_width() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A4; margin: 20mm; }
  body { font-size: 10pt; line-height: 14pt; }
  ul { width: 180pt; padding-left: 0; }
  ul.outside { list-style-position: outside; }
  ul.inside { list-style: disc inside; }
  .auto-cols {
    column-width: 120pt;
    column-gap: 12pt;
    column-fill: balance;
    margin-top: 12pt;
  }
  .capped-cols {
    column-count: 2;
    column-width: 80pt;
    column-gap: 12pt;
    column-fill: balance;
    margin-top: 12pt;
  }
</style>
</head>
<body>
  <ul class="outside">
    <li>Outside marker item with plenty of detailed editorial prose so that even on a full A4 measure it wraps onto a second line cleanly and demonstrates hanging indentation.</li>
  </ul>
  <ul class="inside">
    <li>Inside marker item with plenty of detailed editorial prose so that even on a full A4 measure it wraps onto a second line cleanly and aligns flush with the inline marker.</li>
  </ul>
  <div class="auto-cols">
    <p>Auto column width paragraph alpha with enough content to fill multiple columns automatically across the page width.</p>
    <p>Auto column width paragraph beta continues the flow so balanced columns distribute lines horizontally.</p>
    <p>Auto column width paragraph gamma provides a third block to populate the third computed column track.</p>
  </div>
  <div class="capped-cols">
    <p>Capped columns left content block alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.</p>
    <p>Capped columns right content block mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega.</p>
  </div>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate list & column-width doc");
    assert_eq!(tree.pages.len(), 1);

    let runs: Vec<(f32, f32, String)> = tree.pages[0]
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                x,
                baseline_y,
                text,
                ..
            } => Some((*x, *baseline_y, text.clone())),
            _ => None,
        })
        .collect();

    // Outside list: body line 1 and body line 2 share the same indented X, which is > bullet X.
    let out_l1 = runs
        .iter()
        .find(|(_, _, t)| t.contains("Outside marker"))
        .expect("outside line 1");
    let out_l2 = runs
        .iter()
        .find(|(_, y, t)| *y > out_l1.1 + 1.0 && *y < out_l1.1 + 30.0 && !t.contains("Inside"))
        .expect("outside line 2");
    assert!(
        (out_l1.0 - out_l2.0).abs() < 1.5,
        "outside list body line 1 ({}) and line 2 ({}) should align at hanging indent",
        out_l1.0,
        out_l2.0
    );

    // Inside list: marker flows inline at the start of line 1, `"Inside marker..."` immediately
    // follows it on the same baseline, and line 2 wraps flush under the marker (zero hanging indent).
    let in_l1 = runs
        .iter()
        .find(|(_, _, t)| t.contains("Inside marker"))
        .expect("inside line 1");
    let in_marker = runs
        .iter()
        .find(|(x, y, t)| (*y - in_l1.1).abs() < 1.0 && *x < in_l1.0 && t.contains('•'))
        .expect("inside inline bullet marker on same baseline as line 1");
    let in_l2 = runs
        .iter()
        .find(|(_, y, t)| *y > in_l1.1 + 1.0 && *y < in_l1.1 + 30.0 && !t.contains("Auto column"))
        .expect("inside line 2");
    assert!(
        in_l1.0 > in_marker.0 && in_l1.0 < out_l1.0 - 4.0,
        "inside list text ({}) should immediately follow inline marker ({}) left of outside body ({})",
        in_l1.0,
        in_marker.0,
        out_l1.0
    );
    assert!(
        (in_marker.0 - in_l2.0).abs() < 1.5,
        "inside list line 2 ({}) should wrap flush under inline marker ({})",
        in_l2.0,
        in_marker.0
    );

    // `column-width: 120pt` on A4 (~481pt content width) should compute 3 columns (> 1 distinct X bucket).
    let mut auto_col_xs: Vec<i32> = runs
        .iter()
        .filter(|(_, _, t)| {
            t.contains("Auto column")
                || t.contains("column")
                || t.contains("balanced")
                || t.contains("computed")
        })
        .map(|(x, _, _)| (x / 20.0).round() as i32)
        .collect();
    auto_col_xs.sort_unstable();
    auto_col_xs.dedup();
    assert!(
        auto_col_xs.len() >= 2,
        "column-width: 120pt should distribute content across >= 2 columns, got X buckets {:?}",
        auto_col_xs
    );

    // `column-count: 2; column-width: 80pt;` must cap at 2 columns.
    let mut capped_col_xs: Vec<i32> = runs
        .iter()
        .filter(|(_, _, t)| {
            t.contains("Capped")
                || t.contains("delta")
                || t.contains("omicron")
                || t.contains("omega")
        })
        .map(|(x, _, _)| (x / 20.0).round() as i32)
        .collect();
    capped_col_xs.sort_unstable();
    capped_col_xs.dedup();
    assert!(
        capped_col_xs.len() <= 2,
        "column-count: 2 with column-width: 80pt must cap at 2 columns, got {:?}",
        capped_col_xs
    );
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn mix_blend_mode_clip_path_and_text_shadow_pdf_and_determinism() {
    let fonts = load_test_fonts();
    let svg_uri = "data:image/svg+xml;utf8,%3Csvg%20xmlns%3D%27http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%27%20width%3D%2780%27%20height%3D%2780%27%3E%3Crect%20width%3D%2780%27%20height%3D%2780%27%20fill%3D%27%230077cc%27%2F%3E%3C%2Fsvg%3E";
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Compositing, Clip-Path, and Text-Shadow</title>
<style>
  @page {{ size: A4; margin: 20mm; }}
  body {{ font-size: 10pt; color: device-cmyk(0, 0, 0, 1); }}
  h1 {{
    font-size: 18pt;
    text-shadow: 1.5pt 1.5pt 0 device-cmyk(0, 0, 0, 0.35);
  }}
  p.blurred {{
    text-shadow: 1pt 2pt 3pt device-cmyk(0.6, 0.2, 0, 0.2);
  }}
  .multiply-card {{
    width: 160pt;
    padding: 8pt;
    background: device-cmyk(0, 0.7, 0.7, 0);
    mix-blend-mode: multiply;
    clip-path: polygon(50% 0%, 100% 50%, 50% 100%, 0% 50%);
  }}
  .inset-card {{
    width: 160pt;
    padding: 8pt;
    background: device-cmyk(0.5, 0, 0.2, 0);
    clip-path: inset(4pt 6pt round 4pt);
  }}
  .ellipse-card {{
    width: 160pt;
    padding: 8pt;
    background: device-cmyk(0.2, 0.2, 0.6, 0);
    clip-path: ellipse(45% 40% at 50% 50%);
  }}
  img.avatar {{
    width: 60pt;
    height: 60pt;
    clip-path: circle(50%);
    mix-blend-mode: darken;
  }}
</style>
</head>
<body>
  <h1>Shadowed Editorial Title</h1>
  <p class="blurred">Blurred vector text shadow remains crisp and deterministic.</p>
  <div class="multiply-card"><p>Multiply diamond card</p></div>
  <div class="inset-card"><p>Inset rounded clip</p></div>
  <div class="ellipse-card"><p>Ellipse clip</p></div>
  <img class="avatar" src="{svg_uri}" alt="Circular avatar" />
</body>
</html>"#
    );

    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(make_minimal_cmyk_icc()),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        ..PdfOptions::default()
    };

    let (tree, pdf1) = render_html_to_pdf_with_prepress(
        &html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect("render Step 3.4 PDF/X-4");

    let items = &tree.pages[0].items;

    // 1. BlendModePush / BlendModePop balance and modes.
    let blend_pushes: Vec<BlendMode> = items
        .iter()
        .filter_map(|ti| match ti.item {
            DrawItem::BlendModePush { mode } => Some(mode),
            _ => None,
        })
        .collect();
    let blend_pops = items
        .iter()
        .filter(|ti| matches!(ti.item, DrawItem::BlendModePop))
        .count();
    assert!(
        blend_pushes.contains(&BlendMode::Multiply),
        "expected BlendMode::Multiply in FragmentTree, got {:?}",
        blend_pushes
    );
    assert!(
        blend_pushes.contains(&BlendMode::Darken),
        "expected BlendMode::Darken on <img> in FragmentTree, got {:?}",
        blend_pushes
    );
    assert_eq!(
        blend_pushes.len(),
        blend_pops,
        "BlendModePush/Pop must balance"
    );

    // 2. ClipPathPush count (polygon, inset, ellipse, circle = 4).
    let clip_path_count = items
        .iter()
        .filter(|ti| matches!(ti.item, DrawItem::ClipPathPush { .. }))
        .count();
    assert_eq!(
        clip_path_count, 4,
        "expected 4 ClipPathPush items (polygon, inset, ellipse, circle)"
    );

    // 3. Text shadow runs: tagged Artifact, positioned before main semantic TextRun.
    let title_shadow_idx = items.iter().position(|ti| {
        ti.tag == SemanticTag::Artifact
            && matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Shadowed Editorial Title"))
    });
    let title_main_idx = items.iter().position(|ti| {
        ti.tag != SemanticTag::Artifact
            && matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Shadowed Editorial Title"))
    });
    assert!(
        matches!((title_shadow_idx, title_main_idx), (Some(s), Some(m)) if s < m),
        "Artifact text-shadow run ({title_shadow_idx:?}) must precede primary heading run ({title_main_idx:?})"
    );

    let blurred_shadow_count = items
        .iter()
        .filter(|ti| {
            ti.tag == SemanticTag::Artifact
                && matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Blurred vector"))
        })
        .count();
    assert!(
        blurred_shadow_count >= 5,
        "blurred text-shadow should emit multi-sample vector artifact runs, got {blurred_shadow_count}"
    );

    // 4. PDF output contains native PDF `/ExtGState /BM /Multiply` & `/BM /Darken` graphics states.
    assert!(
        pdf_contains_name_pair(&pdf1, b"/BM", b"/Multiply"),
        "PDF must emit /BM /Multiply for mix-blend-mode: multiply"
    );
    assert!(
        pdf_contains_name_pair(&pdf1, b"/BM", b"/Darken"),
        "PDF must emit /BM /Darken for mix-blend-mode: darken"
    );

    // 5. PDF/X-4 structural compliance check passes with zero errors!
    let audit = audit_pdfx4_bytes(&pdf1);
    let errors: Vec<_> = audit
        .iter()
        .filter(|f| f.severity == PreflightSeverity::Error)
        .collect();
    assert!(
        errors.is_empty(),
        "PDF/X-4 with mix-blend-mode, clip-path, and text-shadow must pass audit: {:?}",
        errors
    );

    // 6. Byte-identical determinism across repeated runs.
    let (_, pdf2) = render_html_to_pdf_with_prepress(
        &html,
        &[],
        &fonts,
        &opts,
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect("second deterministic render");
    assert_eq!(pdf1, pdf2, "Step 3 PDF output must be 100% byte-identical");
}
