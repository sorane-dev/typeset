// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 19 (v0.8.0) integration tests:
//! - WS1: Variable Fonts (`fvar`, `font-variation-settings`, `font-optical-sizing`, `wght` mapping)
//! - WS2: Commercial print standards (`PdfStandard::PdfA4`, `PdfStandard::PdfX4` with CMYK
//!   `GTS_PDFX` `/OutputIntents`) and strict PDF/UA-1 tagging (`/L`/`/LI`/`/Lbl`/`/LBody`,
//!   `/Formula`, per-element `/Lang`)
//! - WS3: Back-of-book index generation (`data-index`, `data-index-sub`, `data-index-sort`,
//!   deduplication, page range compression, clickable internal links, multi-pass convergence)
//! - WS4: Multiple independent footnote streams (`float: footnote(<name>)`, `data-footnote-stream`)
//! - WS5: Pure Rust UAX #9 BiDi (`dir="rtl"`, `direction: rtl`, `unicode-bidi`, bracket mirroring,
//!   RTL `rustybuzz` shaping, L2 visual run reordering)

use std::{collections::BTreeMap, fs, sync::Arc};

use hayro::hayro_syntax::Pdf;
use sorane_typeset::{
    TypesetError,
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, compress_page_ranges, paginate_document},
    pdf::{PdfOptions, PdfStandard, render_pdf},
    prepare_document, render_html_to_pdf,
    wasm::parse_pdf_standard,
};

fn dejavu_sans_bytes() -> Vec<u8> {
    fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").expect("DejaVuSans.ttf installed")
}

fn load_system_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let regular = dejavu_sans_bytes();
    bundle
        .add_font(FontRole::Regular, regular.clone(), 0)
        .unwrap();
    let bold = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf").unwrap_or(regular);
    bundle.add_font(FontRole::Bold, bold, 0).unwrap();
    if let Ok(ja) = fs::read("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf") {
        bundle.add_font(FontRole::CjkFallback, ja, 0).unwrap();
    }
    bundle
}

/// Patch or append a raw OpenType/SFNT table into a TrueType font byte buffer with valid
/// table checksums and sorted table directory records.
fn patch_sfnt_table(font: &[u8], target_tag: [u8; 4], payload: &[u8]) -> Vec<u8> {
    assert!(font.len() >= 12);
    let sfnt_ver = u32::from_be_bytes(font[0..4].try_into().unwrap());
    let num_tables = u16::from_be_bytes(font[4..6].try_into().unwrap()) as usize;

    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag: [u8; 4] = font[rec..rec + 4].try_into().unwrap();
        let offset = u32::from_be_bytes(font[rec + 8..rec + 12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(font[rec + 12..rec + 16].try_into().unwrap()) as usize;
        tables.insert(tag, font[offset..offset + length].to_vec());
    }
    tables.insert(target_tag, payload.to_vec());

    let n = tables.len() as u16;
    let entry_selector = (15 - n.leading_zeros()) as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = n * 16 - search_range;

    let mut out = Vec::with_capacity(font.len() + payload.len() + 64);
    out.extend_from_slice(&sfnt_ver.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let dir_start = out.len();
    out.resize(dir_start + tables.len() * 16, 0);

    for (idx, (tag, data)) in tables.iter().enumerate() {
        let offset = out.len() as u32;
        let length = data.len() as u32;
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let mut checksum = 0u32;
        for &chunk in out[offset as usize..].as_chunks::<4>().0 {
            checksum = checksum.wrapping_add(u32::from_be_bytes(chunk));
        }
        let rec = dir_start + idx * 16;
        out[rec..rec + 4].copy_from_slice(tag);
        out[rec + 4..rec + 8].copy_from_slice(&checksum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&offset.to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&length.to_be_bytes());
    }
    out
}

/// Build a minimal standards-compliant OpenType `fvar` table containing `(tag, min, default, max)` axes.
fn build_synthetic_fvar_table(axes: &[([u8; 4], f32, f32, f32)]) -> Vec<u8> {
    let to_fixed = |v: f32| -> [u8; 4] { ((v * 65536.0).round() as i32).to_be_bytes() };
    let mut out = Vec::new();
    // fvar header (16 bytes)
    out.extend_from_slice(&1u16.to_be_bytes()); // majorVersion = 1
    out.extend_from_slice(&0u16.to_be_bytes()); // minorVersion = 0
    out.extend_from_slice(&16u16.to_be_bytes()); // axesArrayOffset = 16
    out.extend_from_slice(&2u16.to_be_bytes()); // reserved = 2
    out.extend_from_slice(&(axes.len() as u16).to_be_bytes()); // axisCount
    out.extend_from_slice(&20u16.to_be_bytes()); // axisSize = 20
    out.extend_from_slice(&0u16.to_be_bytes()); // instanceCount = 0
    out.extend_from_slice(&4u16.to_be_bytes()); // instanceSize
    // VariationAxisRecord entries (20 bytes each)
    for (idx, &(tag, min_v, def_v, max_v)) in axes.iter().enumerate() {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&to_fixed(min_v));
        out.extend_from_slice(&to_fixed(def_v));
        out.extend_from_slice(&to_fixed(max_v));
        out.extend_from_slice(&0u16.to_be_bytes()); // flags
        out.extend_from_slice(&(256u16 + idx as u16).to_be_bytes()); // axisNameID
    }
    out
}

/// Build a minimal valid 128-byte ICC v2.1 CMYK profile header accepted by `krilla::icc::ICCProfile<4>`.
fn build_minimal_cmyk_icc_profile() -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes()); // profile size
    icc[8] = 2; // major version 2
    icc[9] = 0x10; // minor version 1.0
    icc[12..16].copy_from_slice(b"prtr"); // output device profile
    icc[16..20].copy_from_slice(b"CMYK"); // 4-channel CMYK data color space
    icc[20..24].copy_from_slice(b"XYZ "); // PCS
    icc[36..40].copy_from_slice(b"acsp"); // ICC profile file signature
    icc
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn v08_variable_fonts_axes_optical_sizing_and_pdf_determinism() {
    let base_ttf = dejavu_sans_bytes();
    let fvar = build_synthetic_fvar_table(&[
        (*b"wght", 100.0, 400.0, 900.0),
        (*b"opsz", 8.0, 14.0, 144.0),
        (*b"wdth", 75.0, 100.0, 125.0),
    ]);
    let vf_bytes = patch_sfnt_table(&base_ttf, *b"fvar", &fvar);

    let mut fonts = FontBundle::new();
    let fid = fonts.add_font(FontRole::Regular, vf_bytes, 0).unwrap();
    let axes = fonts.font_axes(fid);
    assert_eq!(axes.len(), 3, "expected wght/opsz/wdth axes from fvar");
    assert!(
        axes.iter()
            .any(|a| a.tag == *b"wght" && a.max_value == 900.0)
    );
    assert!(
        axes.iter()
            .any(|a| a.tag == *b"opsz" && a.max_value == 144.0)
    );
    assert!(
        axes.iter()
            .any(|a| a.tag == *b"wdth" && a.min_value == 75.0)
    );

    let html = r#"<!doctype html>
    <html lang="en"><head><style>
      @page { size: A4; margin: 20mm; }
      .headline { font-size: 28pt; font-weight: 650; }
      .no-opsz { font-size: 28pt; font-optical-sizing: none; font-weight: 400; }
      .explicit { font-size: 16pt; font-variation-settings: "wght" 820, "wdth" 85, "opsz" 200; }
    </style></head><body>
      <p class="headline">Optical Headline</p>
      <p class="no-opsz">Disabled Optical Sizing</p>
      <p class="explicit">Explicit Clamped Axes</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let mut headline_vars = Vec::new();
    let mut no_opsz_vars = Vec::new();
    let mut explicit_vars = Vec::new();
    for page in &tree.pages {
        for ti in &page.items {
            if let DrawItem::TextRun {
                text,
                font_variations,
                ..
            } = &ti.item
            {
                if text.contains("Optical Headline") {
                    headline_vars = font_variations.clone();
                } else if text.contains("Disabled Optical") {
                    no_opsz_vars = font_variations.clone();
                } else if text.contains("Explicit Clamped") {
                    explicit_vars = font_variations.clone();
                }
            }
        }
    }

    assert!(
        headline_vars
            .iter()
            .any(|v| v.tag == *b"opsz" && (v.value - 28.0).abs() < 0.1),
        "expected auto opsz=28.0 on 28pt headline, got {headline_vars:?}"
    );
    assert!(
        headline_vars
            .iter()
            .any(|v| v.tag == *b"wght" && (v.value - 650.0).abs() < 0.1),
        "expected wght=650.0 on font-weight:650 headline, got {headline_vars:?}"
    );
    assert!(
        !no_opsz_vars.iter().any(|v| v.tag == *b"opsz"),
        "expected font-optical-sizing: none to omit opsz, got {no_opsz_vars:?}"
    );
    assert!(
        explicit_vars
            .iter()
            .any(|v| v.tag == *b"wght" && (v.value - 820.0).abs() < 0.1)
            && explicit_vars
                .iter()
                .any(|v| v.tag == *b"wdth" && (v.value - 85.0).abs() < 0.1)
            && explicit_vars
                .iter()
                .any(|v| v.tag == *b"opsz" && (v.value - 144.0).abs() < 0.1),
        "expected explicit wght=820, wdth=85, and clamped opsz=144, got {explicit_vars:?}"
    );

    let opts = PdfOptions::default();
    let pdf_a = render_pdf(&tree, &fonts, &opts).unwrap();
    let pdf_b = render_pdf(&tree, &fonts, &opts).unwrap();
    assert_eq!(
        pdf_a, pdf_b,
        "variable font PDF output must be deterministic"
    );
    let parsed = Pdf::new(Arc::new(pdf_a)).expect("valid variable font PDF");
    assert_eq!(parsed.pages().len(), 1);
}

#[test]
fn v08_pdfa4_pdfx4_output_intent_and_pdfua1_strict_tagging() {
    assert_eq!(parse_pdf_standard("pdf-a4").unwrap(), PdfStandard::PdfA4);
    assert_eq!(parse_pdf_standard("pdf/a-4").unwrap(), PdfStandard::PdfA4);
    assert_eq!(parse_pdf_standard("pdf-x4").unwrap(), PdfStandard::PdfX4);
    assert_eq!(parse_pdf_standard("pdf/x-4").unwrap(), PdfStandard::PdfX4);

    let fonts = load_system_fonts();
    let cmyk_icc = build_minimal_cmyk_icc_profile();

    // 1. PDF/X-4 requires a CMYK ICC profile.
    let cmyk_html = r#"<!doctype html>
    <html lang="en"><head><style>
      @page { size: A5; margin: 15mm; bleed: 3mm; marks: crop cross; }
      h1 { color: device-cmyk(0.85, 0.2, 0.0, 0.1); }
      p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
    </style></head><body>
      <h1>Commercial Print Proof</h1>
      <p>CMYK prepress text for PDF/X-4 validation.</p>
    </body></html>"#;

    let missing_icc_err = render_html_to_pdf(
        cmyk_html,
        &[],
        &fonts,
        &PdfOptions {
            standard: PdfStandard::PdfX4,
            ..Default::default()
        },
    );
    assert!(
        matches!(missing_icc_err, Err(TypesetError::PdfEncode(_))),
        "PdfStandard::PdfX4 without cmyk_profile must return PdfEncode error"
    );

    let x4_opts = PdfOptions {
        title: Some("Prepress Proof".to_owned()),
        lang: Some("en".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfX4,
        enable_links: true,
        cmyk_profile: Some(cmyk_icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
    };
    let (_tree_x4, pdf_x4_a) = render_html_to_pdf(cmyk_html, &[], &fonts, &x4_opts).unwrap();
    let (_tree_x4b, pdf_x4_b) = render_html_to_pdf(cmyk_html, &[], &fonts, &x4_opts).unwrap();
    assert_eq!(pdf_x4_a, pdf_x4_b, "PDF/X-4 bytes must be deterministic");
    assert!(
        contains_subslice(&pdf_x4_a, b"/S /GTS_PDFX"),
        "PDF/X-4 must emit /S /GTS_PDFX OutputIntent"
    );
    assert!(
        contains_subslice(&pdf_x4_a, b"/OutputIntents"),
        "PDF/X-4 catalog must reference /OutputIntents"
    );
    assert!(
        contains_subslice(&pdf_x4_a, b"/DestOutputProfile"),
        "PDF/X-4 OutputIntent must embed /DestOutputProfile"
    );
    assert!(
        contains_subslice(&pdf_x4_a, b"(Japan Color 2001 Coated)"),
        "PDF/X-4 OutputIntent must carry configured OutputConditionIdentifier"
    );
    assert!(
        contains_subslice(&pdf_x4_a, b"/GTS_PDFXVersion (PDF/X-4)"),
        "PDF/X-4 Info dictionary must declare /GTS_PDFXVersion (PDF/X-4)"
    );
    assert!(
        contains_subslice(&pdf_x4_a, b"/Trapped /False"),
        "PDF/X-4 Info dictionary must declare /Trapped /False"
    );
    let parsed_x4 = Pdf::new(Arc::new(pdf_x4_a)).expect("PDF/X-4 incremental update must parse");
    assert_eq!(parsed_x4.pages().len(), 1);

    // 2. PDF/A-4 (ISO 19005-4 / PDF 2.0) export.
    let a4_html = r#"<!doctype html>
    <html lang="en"><body><h1>Archival Document</h1><p>Long-term ISO 19005-4 archive.</p></body></html>"#;
    let (_tree_a4, pdf_a4) = render_html_to_pdf(
        a4_html,
        &[],
        &fonts,
        &PdfOptions {
            title: Some("Archive 2026".to_owned()),
            lang: Some("en".to_owned()),
            standard: PdfStandard::PdfA4,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        pdf_a4.starts_with(b"%PDF-2.0"),
        "PDF/A-4 must target PDF 2.0"
    );
    let parsed_a4 = Pdf::new(Arc::new(pdf_a4)).expect("valid PDF/A-4");
    assert_eq!(parsed_a4.pages().len(), 1);

    // 3. Strict PDF/UA-1 tagging: L/LI/Lbl/LBody + Formula + per-element /Lang.
    let ua_html = r#"<!doctype html>
    <html lang="ja"><body>
      <h1>アクセシビリティ検証</h1>
      <ul>
        <li>第一項目</li>
        <li>第二項目 <span lang="en">English Phrase</span></li>
      </ul>
      <math display="block">
        <mfrac><mi>a</mi><mi>b</mi></mfrac>
      </math>
      <p lang="fr">Bonjour le monde</p>
    </body></html>"#;
    let ua_opts = PdfOptions {
        title: Some("PDF/UA-1 Strict".to_owned()),
        lang: Some("ja".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfUa1,
        ..Default::default()
    };
    let (tree_ua, pdf_ua) = render_html_to_pdf(ua_html, &[], &fonts, &ua_opts).unwrap();
    let has_lbl = tree_ua.pages[0]
        .items
        .iter()
        .any(|ti| ti.tag == SemanticTag::ListLabel);
    let has_lbody = tree_ua.pages[0]
        .items
        .iter()
        .any(|ti| ti.tag == SemanticTag::ListBody);
    let has_formula = tree_ua.pages[0]
        .items
        .iter()
        .any(|ti| matches!(ti.tag, SemanticTag::Formula { .. }));
    assert!(
        has_lbl && has_lbody,
        "expected ListLabel and ListBody tags in IR"
    );
    assert!(
        has_formula,
        "expected Formula semantic tag for MathML in IR"
    );

    assert!(
        contains_subslice(&pdf_ua, b"/S/L") || contains_subslice(&pdf_ua, b"/S /L"),
        "PDF/UA-1 must emit /L"
    );
    assert!(
        contains_subslice(&pdf_ua, b"/S/LI") || contains_subslice(&pdf_ua, b"/S /LI"),
        "PDF/UA-1 must emit /LI"
    );
    assert!(
        contains_subslice(&pdf_ua, b"/S/Lbl") || contains_subslice(&pdf_ua, b"/S /Lbl"),
        "PDF/UA-1 must emit /Lbl"
    );
    assert!(
        contains_subslice(&pdf_ua, b"/S/LBody") || contains_subslice(&pdf_ua, b"/S /LBody"),
        "PDF/UA-1 must emit /LBody"
    );
    assert!(
        contains_subslice(&pdf_ua, b"/S/Formula") || contains_subslice(&pdf_ua, b"/S /Formula"),
        "PDF/UA-1 must emit /Formula"
    );
    assert!(
        contains_subslice(&pdf_ua, b"/Lang(en)")
            || contains_subslice(&pdf_ua, b"/Lang (en)")
            || contains_subslice(&pdf_ua, b"/Lang(fr)")
            || contains_subslice(&pdf_ua, b"/Lang (fr)"),
        "PDF/UA-1 must emit per-element /Lang override for foreign-language spans/blocks"
    );
    let parsed_ua = Pdf::new(Arc::new(pdf_ua)).expect("valid PDF/UA-1");
    assert_eq!(parsed_ua.pages().len(), 1);
}

#[test]
fn v08_back_of_book_index_ranges_sort_subterms_and_links() {
    assert_eq!(
        compress_page_ranges(&[5, 2, 1, 2, 3, 7, 8, 9]),
        vec![(1, 3), (5, 5), (7, 9)]
    );

    let fonts = load_system_fonts();
    let html = r#"<!doctype html>
    <html lang="ja"><head><style>
      @page { size: A5; margin: 18mm; }
      .pg { break-after: page; }
    </style></head><body>
      <div class="pg">
        <p><span data-index="組版" data-index-sort="くみはん">組版</span>の基礎と
           <span data-index="文字" data-index-sub="縦書き" data-index-sort="もじ">縦書き</span>。</p>
      </div>
      <div class="pg">
        <p><span data-index="組版" data-index-sort="くみはん">組版</span>の設計と
           <span data-index="組版" data-index-sort="くみはん">組版</span>の重複出現。</p>
      </div>
      <div class="pg">
        <p><span data-index="組版" data-index-sort="くみはん">組版</span>の連続ページ。</p>
      </div>
      <div class="pg">
        <p><span data-index="文字" data-index-sub="縦書き" data-index-sort="もじ">縦書き</span>の詳細。</p>
      </div>
      <div class="pg">
        <p><span data-index="組版" data-index-sort="くみはん">組版</span>の最終章。</p>
      </div>
      <section role="doc-index">
        <h2>索引</h2>
      </section>
    </body></html>"#;

    let (tree, pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(tree.convergence.converged, "index pagination must converge");
    assert!(
        tree.convergence.passes >= 2,
        "index generation must run >= 2 passes"
    );
    assert_eq!(tree.pages.len(), 6, "5 content pages + 1 index page");
    assert!(
        tree.index_entries.len() >= 6,
        "expected all marked index entries collected, got {}",
        tree.index_entries.len()
    );

    let index_page = tree.pages.last().unwrap();
    let mut term_y: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut index_text = String::new();
    let mut internal_links = Vec::new();
    for ti in &index_page.items {
        if let DrawItem::TextRun {
            x,
            baseline_y,
            text,
            href,
            ..
        } = &ti.item
        {
            index_text.push_str(text);
            index_text.push(' ');
            for key in ["組版", "文字", "縦書き"] {
                if text.contains(key) {
                    term_y.entry(key.to_owned()).or_insert((*x, *baseline_y));
                }
            }
            if let Some(h) = href
                && h.starts_with('#')
            {
                internal_links.push(h.clone());
            }
        }
    }

    assert!(
        index_text.contains("1\u{2013}3") && index_text.contains('5'),
        "expected compressed range 1–3 and 5 in index page, got {index_text:?}"
    );
    let (_x_kumi, y_kumi) = term_y["組版"];
    let (x_moji, y_moji) = term_y["文字"];
    let (x_tate, y_tate) = term_y["縦書き"];
    assert!(
        y_kumi < y_moji,
        "data-index-sort must place くみはん ({y_kumi}) before もじ ({y_moji})"
    );
    assert!(
        y_moji < y_tate && x_tate > x_moji + 10.0,
        "subterm 縦書き ({x_tate}, {y_tate}) must appear indented below 文字 ({x_moji}, {y_moji})"
    );
    assert!(
        !internal_links.is_empty(),
        "index page references must emit clickable internal #anchor links"
    );
    for link in &internal_links {
        let id = link.trim_start_matches('#');
        assert!(
            tree.anchors.contains_key(id),
            "index link target {link} must exist in FragmentTree::anchors"
        );
    }

    let parsed = Pdf::new(Arc::new(pdf)).expect("valid indexed PDF");
    assert_eq!(parsed.pages().len(), 6);
}

#[test]
fn v08_multiple_footnote_streams_independent_numbering_and_grouping() {
    let fonts = load_system_fonts();
    let html = r#"<!doctype html>
    <html lang="en"><head><style>
      @page { size: A5; margin: 18mm; }
      .fn-main { float: footnote; }
      .fn-app { float: footnote(apparatus); }
    </style></head><body>
      <p>
        First sentence<span class="fn-main">Primary commentary one.</span>
        with textual variant<span class="fn-app">Manuscript A reads alpha.</span>
        and second note<span class="fn-main">Primary commentary two.</span>
        plus second variant<span data-footnote-stream="apparatus" style="float: footnote;">Manuscript B reads beta.</span>.
      </p>
    </body></html>"#;

    let (tree, pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(tree.pages.len(), 1);
    let page = &tree.pages[0];

    let mut body_text = String::new();
    let mut fn_runs: Vec<(f32, String)> = Vec::new();
    let mut rule_lines = 0usize;
    for ti in &page.items {
        match (&ti.tag, &ti.item) {
            (SemanticTag::Paragraph, DrawItem::TextRun { text, .. }) => {
                body_text.push_str(text);
            }
            (
                SemanticTag::Footnote,
                DrawItem::TextRun {
                    baseline_y, text, ..
                },
            ) => {
                fn_runs.push((*baseline_y, text.clone()));
            }
            (SemanticTag::Artifact, DrawItem::Line { y1, y2, .. }) if (y1 - y2).abs() < 0.1 => {
                rule_lines += 1;
            }
            _ => {}
        }
    }

    assert!(
        body_text.contains("[1]")
            && body_text.contains("[2]")
            && body_text.contains("[a]")
            && body_text.contains("[b]"),
        "expected independent numeric [1],[2] and alphabetic [a],[b] calls, got {body_text:?}"
    );
    assert!(
        rule_lines >= 2,
        "expected separate divider rules for primary and apparatus footnote streams, got {rule_lines}"
    );

    let y_of = |needle: &str| -> f32 {
        fn_runs
            .iter()
            .find(|(_, t)| t.contains(needle))
            .map(|(y, _)| *y)
            .unwrap_or_else(|| panic!("missing footnote text {needle:?} in {fn_runs:?}"))
    };
    let y_p1 = y_of("Primary commentary one");
    let y_p2 = y_of("Primary commentary two");
    let y_a1 = y_of("Manuscript A reads alpha");
    let y_a2 = y_of("Manuscript B reads beta");
    assert!(
        y_p1 < y_p2 && y_p2 < y_a1 && y_a1 < y_a2,
        "expected primary footnotes grouped above apparatus stream: p1={y_p1}, p2={y_p2}, a1={y_a1}, a2={y_a2}"
    );

    let parsed = Pdf::new(Arc::new(pdf)).expect("valid multi-stream footnote PDF");
    assert_eq!(parsed.pages().len(), 1);
}

#[test]
fn v08_bidi_rtl_shaping_bracket_mirroring_and_visual_reordering() {
    let fonts = load_system_fonts();
    let html = r#"<!doctype html>
    <html lang="ar"><head><style>
      @page { size: A5; margin: 18mm; }
      p { font-size: 12pt; }
      .ovr { direction: rtl; unicode-bidi: bidi-override; }
    </style></head><body>
      <p dir="rtl">مرحبا 2026 (سلام)</p>
      <p dir="rtl">שלום World</p>
      <p class="ovr">ABC123</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    assert_eq!(tree.pages.len(), 1);
    let page = &tree.pages[0];
    let content_mid_x = page.margin_pt.left
        + (page.size.width_pt - page.margin_pt.left - page.margin_pt.right) * 0.5;

    let mut runs_by_line: BTreeMap<i32, Vec<(f32, f32, String)>> = BTreeMap::new();
    for ti in &page.items {
        if let DrawItem::TextRun {
            x,
            baseline_y,
            advance_pt,
            text,
            ..
        } = &ti.item
        {
            runs_by_line
                .entry((*baseline_y * 2.0).round() as i32)
                .or_default()
                .push((*x, *advance_pt, text.clone()));
        }
    }
    let lines: Vec<Vec<(f32, f32, String)>> = runs_by_line.into_values().collect();
    assert_eq!(lines.len(), 3, "expected 3 distinct RTL paragraphs");

    // Line 1: `مرحبا 2026 (سلام)` — right-aligned, mirrored brackets, `مرحبا` placed to the right of `2026`.
    let line1 = &lines[0];
    let max_x1 = line1
        .iter()
        .map(|(x, adv, _)| x + adv)
        .fold(0.0_f32, f32::max);
    assert!(
        max_x1 > content_mid_x,
        "RTL paragraph must align to the right margin (max_x={max_x1}, mid={content_mid_x})"
    );
    let x_marhaba = line1
        .iter()
        .find(|(_, _, t)| t.contains("مرحبا"))
        .map(|(x, _, _)| *x)
        .expect("Arabic leading word run");
    let x_digits = line1
        .iter()
        .find(|(_, _, t)| t.contains("2026"))
        .map(|(x, _, _)| *x)
        .expect("embedded LTR digits run");
    let x_salam = line1
        .iter()
        .find(|(_, _, t)| t.contains("سلام"))
        .map(|(x, _, _)| *x)
        .expect("trailing Arabic word run");
    assert!(
        x_marhaba > x_digits && x_digits > x_salam,
        "UAX #9 L2 visual order must place مرحبا ({x_marhaba}) right of 2026 ({x_digits}) right of سلام ({x_salam})"
    );
    let line1_joined: String = line1.iter().map(|(_, _, t)| t.as_str()).collect();
    assert!(
        line1_joined.contains(')') && line1_joined.contains('('),
        "expected paired parentheses preserved/mirrored in RTL line, got {line1_joined:?}"
    );

    // Line 2: Hebrew `שלום` right of English `World`.
    let line2 = &lines[1];
    let x_shalom = line2
        .iter()
        .find(|(_, _, t)| t.contains("שלום"))
        .map(|(x, _, _)| *x)
        .expect("Hebrew word run");
    let x_world = line2
        .iter()
        .find(|(_, _, t)| t.contains("World"))
        .map(|(x, _, _)| *x)
        .expect("embedded Latin word run");
    assert!(
        x_shalom > x_world,
        "expected Hebrew שלום ({x_shalom}) to the right of embedded English World ({x_world})"
    );

    let pdf_a = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let pdf_b = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf_a, pdf_b, "RTL BiDi PDF output must be deterministic");
    let parsed = Pdf::new(Arc::new(pdf_a)).expect("valid RTL BiDi PDF");
    assert_eq!(parsed.pages().len(), 1);
}
