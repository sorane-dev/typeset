// SPDX-License-Identifier: MIT OR Apache-2.0

//! W3C JLREQ Kihon-Hanmen & Vertical Grid Deepening integration tests:
//! - Heading N-line gyodori (`-sorane-gyodori`, JLREQ §4.1.6) in horizontal & vertical modes
//! - Jidori (`-sorane-jidori`, JLREQ §4.1.7) in horizontal & vertical modes (including 2-char headings)
//! - Figure / replaced block span snapping to line-grid multiples (JLREQ §4.3.3)
//! - Vertical `column-count` multi-band layout (段組, JLREQ §2.3) on `<body>` and scoped `<section>`

use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::PdfOptions,
    prepare_document, render_html_to_pdf,
};

fn load_ja_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let candidates = [
        "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        "/usr/share/fonts/opentype/ipafont-mincho/ipam.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path)
            && bundle.add_font(FontRole::Regular, bytes, 0).is_ok()
        {
            return bundle;
        }
    }
    panic!("no Japanese font installed in test environment");
}

#[test]
fn horizontal_and_vertical_gyodori_allocates_exact_n_line_band() {
    let fonts = load_ja_fonts();

    // Horizontal 3-line gyodori on an 18pt baseline grid.
    let h_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  body { font-size: 10pt; line-height: 18pt; --sorane-baseline-grid: 18pt; }
  h2 { font-size: 15pt; line-height: 20pt; -sorane-gyodori: 3; }
  p { margin: 0; }
</style></head>
<body>
  <h2>第一章 はじめに</h2>
  <p>見出し直後の本文一行目は三行取りの直下に厳密整列する。</p>
</body>
</html>"#;

    let h_doc = prepare_document(h_html, &[]);
    let h_tree = paginate_document(&h_doc, &fonts).expect("paginate horizontal gyodori");
    assert_eq!(h_tree.pages.len(), 1);
    let h_page = &h_tree.pages[0];
    let origin_y = h_page.margin_pt.top;
    let pitch = 18.0_f32;
    let band_h = 3.0 * pitch; // 54pt

    let mut heading_baseline: Option<f32> = None;
    let mut body_baseline: Option<f32> = None;
    for item in &h_page.items {
        if let DrawItem::TextRun { baseline_y, .. } = &item.item {
            match item.tag {
                SemanticTag::Heading(2) if heading_baseline.is_none() => {
                    heading_baseline = Some(*baseline_y);
                }
                SemanticTag::Paragraph if body_baseline.is_none() => {
                    body_baseline = Some(*baseline_y);
                }
                _ => {}
            }
        }
    }
    let hb = heading_baseline.expect("horizontal gyodori heading baseline");
    let bb = body_baseline.expect("horizontal body baseline after gyodori");
    // Heading sits centered inside [origin_y, origin_y + 54pt].
    assert!(
        hb > origin_y + 18.0 && hb < origin_y + band_h - 10.0,
        "heading baseline {hb:.2}pt should be vertically centered inside [{origin_y:.2}, {:.2}]",
        origin_y + band_h
    );
    // Following body line lands on grid row 3: origin_y + (3 + 0.75) * 18pt.
    let expected_body_base = origin_y + (3.0 + 0.75) * pitch;
    assert!(
        (bb - expected_body_base).abs() < 0.25,
        "body baseline after 3-line gyodori expected {expected_body_base:.2}pt, got {bb:.2}pt"
    );

    // Vertical 3-line gyodori on a 20-line kihon-hanmen grid.
    let v_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  html { writing-mode: vertical-rl; --sorane-lines-per-column: 20; font-size: 10pt; line-height: 1.5; }
  h2 { font-size: 15pt; -sorane-gyodori: 3; }
</style></head>
<body>
  <p>前の本文行。</p>
  <h2>第一章</h2>
  <p>後の本文行。</p>
</body>
</html>"#;

    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).expect("paginate vertical gyodori");
    assert_eq!(v_tree.pages.len(), 1);
    let v_page = &v_tree.pages[0];
    let content_w = v_page.size.width_pt - v_page.margin_pt.left - v_page.margin_pt.right;
    let unit = content_w / 20.0;

    let mut body_xs: Vec<f32> = Vec::new();
    let mut heading_x: Option<f32> = None;
    for item in &v_page.items {
        if let DrawItem::TextRun { x, .. } = &item.item {
            match item.tag {
                SemanticTag::Heading(2) if heading_x.is_none() => heading_x = Some(*x),
                SemanticTag::Paragraph
                    if body_xs.last().is_none_or(|prev| (prev - x).abs() > 1.0) =>
                {
                    body_xs.push(*x);
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        body_xs.len(),
        2,
        "expected 2 vertical body lines, got {body_xs:?}"
    );
    let hx = heading_x.expect("vertical gyodori heading X");
    // Body line 0 at R - 0.5*unit, heading centered in 3-line band [R-4*unit, R-1*unit] => R - 2.5*unit,
    // Body line after heading at R - 4.5*unit (delta = 4 * unit from body line 0).
    let expected_hx = body_xs[0] - 2.0 * unit;
    assert!(
        (hx - expected_hx).abs() < 0.35,
        "vertical 3-line gyodori heading X expected {expected_hx:.2}pt, got {hx:.2}pt (unit={unit:.2})"
    );
    let body_delta = body_xs[0] - body_xs[1];
    assert!(
        (body_delta - 4.0 * unit).abs() < 0.35,
        "vertical body-to-body span across 3-line gyodori expected {:.2}pt (4*unit), got {body_delta:.2}pt",
        4.0 * unit
    );
}

#[test]
fn horizontal_and_vertical_jidori_justifies_short_headings_to_exact_em_span() {
    let fonts = load_ja_fonts();

    // Horizontal 2-char and 4-char jidori (plus centered alignment).
    let h_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  body { font-size: 10pt; }
  h2 { font-size: 12pt; -sorane-jidori: 6; }
  p.j8 { font-size: 10pt; -sorane-jidori: 8; }
  h3 { font-size: 12pt; -sorane-jidori: 6; text-align: center; }
</style></head>
<body>
  <h2>目次</h2>
  <p class="j8">序章解説</p>
  <h3>凡例</h3>
</body>
</html>"#;

    let h_doc = prepare_document(h_html, &[]);
    let h_tree = paginate_document(&h_doc, &fonts).expect("paginate horizontal jidori");
    let h_page = &h_tree.pages[0];
    let content_x = h_page.margin_pt.left;
    let content_w = h_page.size.width_pt - h_page.margin_pt.left - h_page.margin_pt.right;

    let span_of = |tag: SemanticTag| -> (f32, f32) {
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for item in &h_page.items {
            if item.tag == tag
                && let DrawItem::TextRun { x, advance_pt, .. } = &item.item
            {
                min_x = min_x.min(*x);
                max_x = max_x.max(*x + *advance_pt);
            }
        }
        (min_x, max_x - min_x)
    };

    let (h2_x, h2_span) = span_of(SemanticTag::Heading(2));
    assert!(
        (h2_span - 72.0).abs() < 0.75,
        "2-char horizontal jidori:6 at 12pt expected 72pt span, got {h2_span:.2}pt"
    );
    assert!((h2_x - content_x).abs() < 0.5);

    let (_p_x, p_span) = span_of(SemanticTag::Paragraph);
    assert!(
        (p_span - 80.0).abs() < 0.75,
        "4-char horizontal jidori:8 at 10pt expected 80pt span, got {p_span:.2}pt"
    );

    let (h3_x, h3_span) = span_of(SemanticTag::Heading(3));
    assert!(
        (h3_span - 72.0).abs() < 0.75,
        "centered horizontal jidori:6 at 12pt expected 72pt span, got {h3_span:.2}pt"
    );
    let expected_center_x = content_x + (content_w - 72.0) * 0.5;
    assert!(
        (h3_x - expected_center_x).abs() < 1.0,
        "centered jidori start X expected {expected_center_x:.2}pt, got {h3_x:.2}pt"
    );

    // Vertical 2-char and 4-char jidori.
    let v_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  html { writing-mode: vertical-rl; font-size: 10pt; }
  h2 { font-size: 12pt; -sorane-jidori: 6; }
  p { font-size: 10pt; -sorane-jidori: 8; }
</style></head>
<body>
  <h2>目次</h2>
  <p>序章解説</p>
</body>
</html>"#;

    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).expect("paginate vertical jidori");
    let v_page = &v_tree.pages[0];

    let v_span_of = |tag: SemanticTag| -> f32 {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for item in &v_page.items {
            if item.tag == tag
                && let DrawItem::TextRun {
                    baseline_y,
                    advance_pt,
                    glyphs,
                    ..
                } = &item.item
            {
                let glyph_span: f32 = glyphs.iter().map(|g| (-g.y_advance_pt).max(0.0)).sum();
                let run_span = (*advance_pt).max(glyph_span);
                min_y = min_y.min(*baseline_y);
                max_y = max_y.max(*baseline_y + run_span);
            }
        }
        max_y - min_y
    };

    let vh2_span = v_span_of(SemanticTag::Heading(2));
    assert!(
        (vh2_span - 72.0).abs() < 1.2,
        "2-char vertical jidori:6 at 12pt expected ~72pt span, got {vh2_span:.2}pt"
    );
    let vp_span = v_span_of(SemanticTag::Paragraph);
    assert!(
        (vp_span - 80.0).abs() < 1.2,
        "4-char vertical jidori:8 at 10pt expected ~80pt span, got {vp_span:.2}pt"
    );
}

#[test]
fn figure_height_and_vertical_island_snap_to_line_grid_multiples() {
    let fonts = load_ja_fonts();

    // Horizontal: irregular 53pt SVG between two body paragraphs on a 16pt baseline grid.
    let h_html = r##"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  body { font-size: 10pt; line-height: 16pt; --sorane-baseline-grid: 16pt; }
  p { margin: 0; }
</style></head>
<body>
  <p>図版の前に配置された本文段落。</p>
  <svg xmlns="http://www.w3.org/2000/svg" width="120pt" height="53pt" viewBox="0 0 120 53">
    <rect x="0" y="0" width="120" height="53" fill="#dde6f5" />
  </svg>
  <p>図版の後に配置された本文段落。</p>
</body>
</html>"##;

    let h_doc = prepare_document(h_html, &[]);
    let h_tree = paginate_document(&h_doc, &fonts).expect("paginate horizontal figure grid");
    assert_eq!(h_tree.pages.len(), 1);
    let h_page = &h_tree.pages[0];
    let pitch = 16.0_f32;
    let first_base = h_page.margin_pt.top + 0.75 * pitch;

    let mut para_baselines: Vec<f32> = Vec::new();
    for item in &h_page.items {
        if item.tag == SemanticTag::Paragraph
            && let DrawItem::TextRun { baseline_y, .. } = &item.item
            && para_baselines
                .last()
                .is_none_or(|p| (p - baseline_y).abs() > 0.5)
        {
            para_baselines.push(*baseline_y);
        }
    }
    assert_eq!(
        para_baselines.len(),
        2,
        "expected 2 body paragraphs around figure"
    );
    for (idx, by) in para_baselines.iter().enumerate() {
        let k = (by - first_base) / pitch;
        let err = (k - k.round()).abs() * pitch;
        assert!(
            err < 0.15,
            "paragraph {idx} baseline {by:.2}pt drifted off 16pt grid (k={k:.3}, err={err:.3}pt)"
        );
    }
    assert!(
        para_baselines[1] - para_baselines[0] >= 4.0 * pitch - 0.1,
        "53pt figure must reserve at least 4 grid rows (64pt), got {:.2}pt delta",
        para_baselines[1] - para_baselines[0]
    );

    // Vertical: SVG island between two vertical body paragraphs on a 20-line kihon-hanmen grid.
    let v_html = r##"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  html { writing-mode: vertical-rl; --sorane-lines-per-column: 20; font-size: 10pt; }
</style></head>
<body>
  <p>図版前の縦組本文。</p>
  <svg xmlns="http://www.w3.org/2000/svg" width="120pt" height="80pt" viewBox="0 0 120 80">
    <rect x="0" y="0" width="120" height="80" fill="#dde6f5" />
  </svg>
  <p>図版後の縦組本文。</p>
</body>
</html>"##;

    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).expect("paginate vertical figure grid");
    assert_eq!(v_tree.pages.len(), 1);
    let v_page = &v_tree.pages[0];
    let content_w = v_page.size.width_pt - v_page.margin_pt.left - v_page.margin_pt.right;
    let unit = content_w / 20.0;

    let mut body_xs: Vec<f32> = Vec::new();
    for item in &v_page.items {
        if item.tag == SemanticTag::Paragraph
            && let DrawItem::TextRun { x, .. } = &item.item
            && body_xs.last().is_none_or(|p| (p - x).abs() > 1.0)
        {
            body_xs.push(*x);
        }
    }
    assert_eq!(
        body_xs.len(),
        2,
        "expected 2 vertical paragraphs around island, got {body_xs:?}"
    );
    let span = body_xs[0] - body_xs[1];
    let multiples = span / unit;
    let err = (multiples - multiples.round()).abs() * unit;
    assert!(
        err < 0.25 && multiples.round() >= 6.0,
        "vertical body span across SVG island ({span:.2}pt) must be an exact multiple of grid unit ({unit:.2}pt, m={multiples:.3}, err={err:.3}pt)"
    );
}

#[test]
fn vertical_column_count_supports_body_and_scoped_section_multiband_with_rule() {
    let fonts = load_ja_fonts();
    let long_para = "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。何でも薄暗いじめじめした所でニャーニャー泣いていた事だけは記憶している。".repeat(8);

    // Case A: `column-count: 2` declared directly on `<body>`.
    let body_html = format!(
        r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page {{ size: A5; margin: 15mm; }}
  body {{
    writing-mode: vertical-rl;
    column-count: 2;
    column-gap: 20pt;
    column-rule: 0.75pt solid #666666;
    font-size: 10pt;
  }}
</style></head>
<body>
  <p>{long_para}</p>
  <p>{long_para}</p>
</body>
</html>"#
    );

    let doc_a = prepare_document(&body_html, &[]);
    let tree_a = paginate_document(&doc_a, &fonts).expect("paginate body vertical 2-band");
    let page_a = &tree_a.pages[0];
    let mid_y = page_a.margin_pt.top
        + (page_a.size.height_pt - page_a.margin_pt.top - page_a.margin_pt.bottom) * 0.5;

    let mut top_band_runs = 0usize;
    let mut bot_band_runs = 0usize;
    let mut horizontal_rules = 0usize;
    for item in &page_a.items {
        match &item.item {
            DrawItem::TextRun { baseline_y, .. } if item.tag == SemanticTag::Paragraph => {
                if *baseline_y < mid_y - 4.0 {
                    top_band_runs += 1;
                } else if *baseline_y > mid_y + 4.0 {
                    bot_band_runs += 1;
                }
            }
            DrawItem::Line {
                x1,
                y1,
                x2,
                y2,
                width_pt,
                ..
            } if (y1 - y2).abs() < 0.2
                && (x2 - x1).abs() > 100.0
                && (*y1 - mid_y).abs() < 4.0
                && (*width_pt - 0.75).abs() < 0.05 =>
            {
                horizontal_rules += 1;
            }
            _ => {}
        }
    }
    assert!(
        top_band_runs > 10,
        "expected runs in upper band, got {top_band_runs}"
    );
    assert!(
        bot_band_runs > 10,
        "expected runs in lower band, got {bot_band_runs}"
    );
    assert_eq!(
        horizontal_rules, 1,
        "expected 1 horizontal column-rule divider between vertical bands"
    );

    // Case B: scoped `<section style="column-count: 2">` inside a single-band vertical document.
    let scoped_html = format!(
        r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page {{ size: A5; margin: 15mm; }}
  html {{ writing-mode: vertical-rl; font-size: 10pt; }}
  section.two-dan {{
    column-count: 2;
    column-gap: 18pt;
    column-rule: 0.5pt solid #444444;
  }}
</style></head>
<body>
  <p>導入の一段組本文。</p>
  <section class="two-dan">
    <p>{long_para}</p>
    <p>{long_para}</p>
  </section>
  <p>結びの一段組本文。この段落は二段組セクション終了後に一段組の縦書きへ復帰する。</p>
</body>
</html>"#
    );

    let doc_b = prepare_document(&scoped_html, &[]);
    let tree_b = paginate_document(&doc_b, &fonts).expect("paginate scoped vertical 2-band");
    assert!(
        tree_b.pages.len() >= 3,
        "expected >= 3 pages (intro, 2-band section, outro), got {}",
        tree_b.pages.len()
    );

    // Page 2 (index 1) must have both upper & lower bands plus horizontal divider rule.
    let sec_page = &tree_b.pages[1];
    let sec_mid_y = sec_page.margin_pt.top
        + (sec_page.size.height_pt - sec_page.margin_pt.top - sec_page.margin_pt.bottom) * 0.5;
    let sec_top = sec_page
        .items
        .iter()
        .filter(|it| matches!(&it.item, DrawItem::TextRun { baseline_y, .. } if *baseline_y < sec_mid_y - 4.0))
        .count();
    let sec_bot = sec_page
        .items
        .iter()
        .filter(|it| matches!(&it.item, DrawItem::TextRun { baseline_y, .. } if *baseline_y > sec_mid_y + 4.0))
        .count();
    let sec_rule = sec_page
        .items
        .iter()
        .filter(|it| {
            matches!(
                &it.item,
                DrawItem::Line { x1, y1, x2, y2, .. }
                    if (y1 - y2).abs() < 0.2 && (x2 - x1).abs() > 100.0 && (*y1 - sec_mid_y).abs() < 4.0
            )
        })
        .count();
    assert!(
        sec_top > 10 && sec_bot > 10,
        "scoped 2-band section should fill both bands (top={sec_top}, bot={sec_bot})"
    );
    assert_eq!(
        sec_rule, 1,
        "scoped 2-band section should emit horizontal divider rule"
    );

    // Final page (outro) should have NO band divider rule and start at top margin.
    let outro_page = tree_b.pages.last().expect("outro page");
    let outro_rules = outro_page
        .items
        .iter()
        .filter(|it| matches!(&it.item, DrawItem::Line { y1, y2, .. } if (y1 - y2).abs() < 0.2))
        .count();
    assert_eq!(
        outro_rules, 0,
        "outro single-band page should not carry scoped column-rule"
    );

    // End-to-end deterministic PDF check.
    let (_, pdf1) = render_html_to_pdf(&scoped_html, &[], &fonts, &PdfOptions::default())
        .expect("render scoped vertical 2-band PDF #1");
    let (_, pdf2) = render_html_to_pdf(&scoped_html, &[], &fonts, &PdfOptions::default())
        .expect("render scoped vertical 2-band PDF #2");
    assert_eq!(pdf1, pdf2, "PDF output must be byte-for-byte deterministic");
    assert!(pdf1.starts_with(b"%PDF-"));
}
