// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for:
//! - Spread & facing-page parity (`break-before: recto | verso` in LTR & RTL vertical-rl, `@page :blank` master resolution)
//! - Multi-signature booklet imposition (折り丁 `signature_pages`) and spine collation marks (背丁 `collation_marks`)
//! - OpenType vertical glyphs, CJK punctuation trimming (`trim-all` / `vhal` / `vkrn`), vertical Variable Fonts parity,
//!   and UAX #50 `Tr` fallback rotation when `vert` GSUB is absent
//! - Modern OpenType format capabilities (`CFF2`, `COLR` v0/v1, `SVG`, `fvar`, `avar` v2, Beyond 64K `num_glyphs > 65_535`)
//! - Beyond 64K safe PDF outline bridge (`glyph_id > 65_535` without `krilla` panic)

use std::collections::BTreeMap;

use sorane_typeset::{
    css::values::PageSize,
    font::{FontBundle, FontId, FontRole, FontVariation, ShapedGlyph, inspect_font_capabilities},
    inline::{ColorRgba, PaintColor},
    layout::{
        BindingSide, DrawItem, FragmentTree, ImpositionMode, ImpositionOptions, PageFragment,
        SemanticTag, TaggedDrawItem, impose_fragment_tree, paginate_document,
    },
    pdf::{PdfMetadata, PdfOptions, PdfStandard, render_pdf_with_metadata},
    prepare_document, render_html_to_pdf,
    style::{MarkStyle, PageMarks, PhysicalEdges, WritingMode},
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

fn load_latin_no_vert_font() -> Option<FontBundle> {
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut bundle = FontBundle::new();
            if bundle.add_font(FontRole::Regular, bytes, 0).is_ok() {
                return Some(bundle);
            }
        }
    }
    None
}

fn page_text_joined(page: &PageFragment) -> String {
    let mut out = String::new();
    for item in &page.items {
        if let DrawItem::TextRun { text, .. } = &item.item {
            out.push_str(text);
        }
    }
    out
}

#[test]
fn recto_verso_breaks_and_blank_page_master_work_in_ltr_and_rtl() {
    let fonts = load_ja_fonts();

    // LTR horizontal book: `recto` is odd (:right), inserted page 2 gets `@page :blank`.
    let ltr_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page {
    size: A5;
    margin: 15mm;
    @top-center { content: "RUNNING-HEAD"; }
  }
  @page :blank {
    margin: 30mm;
    @top-center { content: none; }
  }
  section.ch2 { break-before: recto; }
  section.ch3 { break-before: verso; }
</style></head>
<body>
  <section class="ch1"><p>CHAPTER-ONE</p></section>
  <section class="ch2"><p>CHAPTER-TWO</p></section>
  <section class="ch3"><p>CHAPTER-THREE</p></section>
</body>
</html>"#;

    let ltr_doc = prepare_document(ltr_html, &[]);
    let ltr_tree = paginate_document(&ltr_doc, &fonts).expect("paginate LTR recto/verso");
    assert_eq!(
        ltr_tree.pages.len(),
        4,
        "expected 4 pages (1, blank 2, recto 3, verso 4)"
    );
    assert!(page_text_joined(&ltr_tree.pages[0]).contains("CHAPTER-ONE"));
    assert!(page_text_joined(&ltr_tree.pages[0]).contains("RUNNING-HEAD"));
    // Page 2 is blank: `@page :blank` suppresses RUNNING-HEAD AND sets 30mm margin (~85pt).
    let blank_p = &ltr_tree.pages[1];
    assert!(
        !page_text_joined(blank_p).contains("RUNNING-HEAD"),
        "@page :blank must suppress running header on skipped blank page 2"
    );
    assert!(
        blank_p.margin_pt.top > 80.0,
        "@page :blank margin (30mm ~= 85pt) must apply to blank page 2, got {:.2}pt",
        blank_p.margin_pt.top
    );
    // Page 3 is chapter 2 (recto = odd): normal 15mm margin (~42.5pt) and running header preserved!
    let ch2_p = &ltr_tree.pages[2];
    assert!(page_text_joined(ch2_p).contains("CHAPTER-TWO"));
    assert!(
        page_text_joined(ch2_p).contains("RUNNING-HEAD"),
        "chapter opening page 3 must NOT inherit @page :blank header suppression"
    );
    assert!(
        ch2_p.margin_pt.top < 50.0,
        "chapter opening page 3 must NOT inherit @page :blank margin, got {:.2}pt",
        ch2_p.margin_pt.top
    );
    assert!(page_text_joined(&ltr_tree.pages[3]).contains("CHAPTER-THREE"));

    // RTL Japanese vertical-rl book: `recto` MUST STILL be odd (:left in right-bound books!).
    let rtl_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page {
    size: A5;
    margin: 15mm;
    @top-center { content: "柱タイトル"; }
  }
  @page :blank {
    margin: 28mm;
    @top-center { content: none; }
  }
  html { writing-mode: vertical-rl; font-size: 10pt; }
  section.ch2 { break-before: recto; }
  section.ch3 { break-before: verso; }
</style></head>
<body>
  <section class="ch1"><p>第一章本文</p></section>
  <section class="ch2"><p>第二章本文</p></section>
  <section class="ch3"><p>第三章本文</p></section>
</body>
</html>"#;

    let rtl_doc = prepare_document(rtl_html, &[]);
    let rtl_tree =
        paginate_document(&rtl_doc, &fonts).expect("paginate RTL vertical-rl recto/verso");
    assert_eq!(
        rtl_tree.pages.len(),
        4,
        "vertical-rl recto must break to odd page 3 with blank page 2, then verso on page 4"
    );
    assert!(page_text_joined(&rtl_tree.pages[0]).contains("第一章"));
    assert!(
        !page_text_joined(&rtl_tree.pages[1]).contains("柱タイトル"),
        "vertical-rl blank page 2 must suppress running header via @page :blank"
    );
    assert!(rtl_tree.pages[1].margin_pt.top > 75.0);
    assert!(page_text_joined(&rtl_tree.pages[2]).contains("第二章"));
    assert!(page_text_joined(&rtl_tree.pages[2]).contains("柱タイトル"));
    assert!(rtl_tree.pages[2].margin_pt.top < 50.0);
    assert!(page_text_joined(&rtl_tree.pages[3]).contains("第三章"));
}

#[test]
fn multi_signature_booklet_imposition_and_collation_marks() {
    let fonts = load_ja_fonts();
    let mut pages = Vec::new();
    for p in 1..=16usize {
        let label = format!("P{p:02}");
        let shaped = fonts.shape_run(FontId(0), &label, 10.0);
        pages.push(PageFragment {
            page_number: p,
            display_page_number: p,
            page_counter_style: None,
            page_name: None,
            size: PageSize::A4,
            margin_pt: PhysicalEdges {
                top: 36.0,
                right: 36.0,
                bottom: 36.0,
                left: 36.0,
            },
            bleed_pt: 8.5,
            marks: PageMarks {
                crop: true,
                cross: true,
            },
            marks_style: MarkStyle::Japanese,
            fold_marks_x_pt: Vec::new(),
            baseline_grid_pt: None,
            items: vec![TaggedDrawItem {
                tag: SemanticTag::Paragraph,
                item: DrawItem::TextRun {
                    x: 40.0,
                    baseline_y: 60.0,
                    font_id: FontId(0),
                    font_size_pt: 10.0,
                    color: PaintColor::Rgba(ColorRgba::BLACK),
                    text: label,
                    glyphs: shaped.glyphs,
                    advance_pt: shaped.advance_pt,
                    rotation_deg: 0.0,
                    href: None,
                    font_variations: Vec::new(),
                    lang: None,
                },
            }],
        });
    }
    let tree = FragmentTree {
        diagnostics: Vec::new(),
        pages,
        outlines: Vec::new(),
        anchors: BTreeMap::new(),
        convergence: sorane_typeset::layout::ConvergenceInfo {
            passes: 1,
            converged: true,
        },
        index_entries: Vec::new(),
        reading_progression: WritingMode::VerticalRl,
    };

    // Right-bound 2 signatures of 8 pages each (折り丁 = 8頁折 × 2) with 背丁 collation marks.
    let opts_r = ImpositionOptions::new(ImpositionMode::Booklet)
        .with_binding(BindingSide::Right)
        .with_signature_pages(8)
        .with_collation_marks(true)
        .with_creep_mm(2.0);
    let imposed_r = impose_fragment_tree(&tree, &opts_r);
    assert_eq!(
        imposed_r.pages.len(),
        8,
        "16 pages in 8-page signatures = 8 imposed sheet sides"
    );

    let slot_w = PageSize::A4.width_pt;
    let half_labels = |sheet: &PageFragment| -> (String, String) {
        let mut left = String::new();
        let mut right = String::new();
        for it in &sheet.items {
            if let DrawItem::TextRun { x, text, .. } = &it.item {
                if *x < slot_w {
                    left.push_str(text);
                } else {
                    right.push_str(text);
                }
            }
        }
        (left, right)
    };
    // Signature 0 (pages 1..=8), right-bound: front outer = [P01 | P08], back outer = [P07 | P02]
    assert_eq!(
        half_labels(&imposed_r.pages[0]),
        ("P01".into(), "P08".into())
    );
    assert_eq!(
        half_labels(&imposed_r.pages[1]),
        ("P07".into(), "P02".into())
    );
    // Signature 1 (pages 9..=16), right-bound: front outer = [P09 | P16], back outer = [P15 | P10]
    assert_eq!(
        half_labels(&imposed_r.pages[4]),
        ("P09".into(), "P16".into())
    );
    assert_eq!(
        half_labels(&imposed_r.pages[5]),
        ("P15".into(), "P10".into())
    );

    // Verify collation marks (背丁): present ONLY on sheet 0 and sheet 4 (outermost front of each signature),
    // centered on spine (`slot_w`), stepping downward monotonically (`y1 > y0`).
    let find_collation_y = |sheet: &PageFragment| -> Option<f32> {
        sheet.items.iter().find_map(|it| {
            if let DrawItem::Rect {
                rect,
                fill:
                    Some(PaintColor::Cmyk {
                        c: 0,
                        m: 0,
                        y: 0,
                        k: 255,
                        ..
                    }),
                ..
            } = &it.item
                && (rect.x + rect.w * 0.5 - slot_w).abs() < 0.5
            {
                Some(rect.y)
            } else {
                None
            }
        })
    };
    let y0 = find_collation_y(&imposed_r.pages[0]).expect("sig 0 front must have collation mark");
    let y1 = find_collation_y(&imposed_r.pages[4]).expect("sig 1 front must have collation mark");
    assert!(
        y1 > y0 + 5.0,
        "collation mark must step downward across signatures (y0={y0}, y1={y1})"
    );
    for idx in [1usize, 2, 3, 5, 6, 7] {
        assert!(
            find_collation_y(&imposed_r.pages[idx]).is_none(),
            "non-outer-front sheet {idx} must not have collation mark"
        );
    }

    // Left-bound 8-page signatures: sig 0 front = [P08 | P01], sig 1 front = [P16 | P09].
    let opts_l = ImpositionOptions::new(ImpositionMode::Booklet)
        .with_binding(BindingSide::Left)
        .with_signature_pages(8);
    let imposed_l = impose_fragment_tree(&tree, &opts_l);
    assert_eq!(
        half_labels(&imposed_l.pages[0]),
        ("P08".into(), "P01".into())
    );
    assert_eq!(
        half_labels(&imposed_l.pages[4]),
        ("P16".into(), "P09".into())
    );
}

#[test]
fn vertical_opentype_features_variations_and_uax50_tr_fallback() {
    let ja_fonts = load_ja_fonts();

    // 1. Vertical Variable Font settings (`font-variation-settings`) and `text-spacing-trim: trim-all`
    let v_html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  html {
    writing-mode: vertical-rl;
    font-size: 11pt;
    text-spacing-trim: trim-all;
    font-variation-settings: "wght" 650, "opsz" 14;
  }
</style></head>
<body>
  <p>「縦組バリアブル軸」と約物詰め（テスト）。</p>
</body>
</html>"#;

    let doc = prepare_document(v_html, &[]);
    let tree = paginate_document(&doc, &ja_fonts).expect("paginate vertical VF + trim-all");
    let page = &tree.pages[0];
    let mut found_vf = false;
    let mut found_open_bracket_upright = false;
    for item in &page.items {
        if let DrawItem::TextRun {
            text,
            rotation_deg,
            font_variations,
            ..
        } = &item.item
            && item.tag == SemanticTag::Paragraph
        {
            if font_variations.contains(&FontVariation::new(*b"wght", 650.0))
                && font_variations.contains(&FontVariation::new(*b"opsz", 14.0))
            {
                found_vf = true;
            }
            if text.contains('「') && rotation_deg.abs() < 0.01 {
                found_open_bracket_upright = true;
            }
        }
    }
    assert!(
        found_vf,
        "vertical TextRun must carry font-variation-settings axes"
    );
    if ja_fonts.has_vert_substitution(FontId(0), '「') {
        assert!(
            found_open_bracket_upright,
            "Japanese font with vert GSUB must keep 「 upright (rotation_deg == 0)"
        );
    }

    // 2. UAX #50 `Tr` fallback rotation when font lacks `vert` GSUB (e.g., DejaVuSans for `—` U+2014).
    if let Some(latin_fonts) = load_latin_no_vert_font() {
        assert!(
            !latin_fonts.has_vert_substitution(FontId(0), '—'),
            "DejaVuSans/LiberationSans should not have vert GSUB for U+2014"
        );
        let fallback_html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  html { writing-mode: vertical-rl; font-size: 12pt; }
</style></head>
<body><p>A—B</p></body>
</html>"#;
        let fdoc = prepare_document(fallback_html, &[]);
        let ftree = paginate_document(&fdoc, &latin_fonts).expect("paginate Tr fallback");
        let dash_rotated = ftree.pages[0].items.iter().any(|it| {
            matches!(
                &it.item,
                DrawItem::TextRun { text, rotation_deg, .. }
                    if text.contains('—') && (*rotation_deg - 90.0).abs() < 0.1
            )
        });
        assert!(
            dash_rotated,
            "UAX #50 Tr character '—' in font without vert GSUB must fall back to 90deg clockwise rotation"
        );
    }

    // End-to-end deterministic PDF render with vertical trim-all + VF.
    let (_, pdf1) = render_html_to_pdf(v_html, &[], &ja_fonts, &PdfOptions::default())
        .expect("render vertical VF PDF #1");
    let (_, pdf2) = render_html_to_pdf(v_html, &[], &ja_fonts, &PdfOptions::default())
        .expect("render vertical VF PDF #2");
    assert_eq!(pdf1, pdf2);
}

/// Build a minimal syntactically valid SFNT container with custom tables to test
/// `inspect_font_capabilities` for CFF2, COLR v1, SVG, fvar, avar v2, and Beyond 64K (> 65,535 glyphs).
fn build_synthetic_modern_beyond64k_sfnt() -> Vec<u8> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();

    // `head` (54 bytes, indexToLocFormat = 1 at offset 50)
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[50..52].copy_from_slice(&1u16.to_be_bytes());
    tables.push((*b"head", head));

    // `maxp` (6 bytes, saturated 0xFFFF)
    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&0xFFFFu16.to_be_bytes());
    tables.push((*b"maxp", maxp));

    // `CFF2`: header (5 bytes) + Top DICT (`offset 12`, op 17 = CharStrings) + CharStrings INDEX count = 70_000
    // Encode integer 12 in CFF2: byte = 12 + 139 = 151 (1 byte), op 17 (1 byte) => topDictLen = 2, headerSize = 5.
    // CharStrings INDEX starts at offset 7 (so encode integer 7 => 7 + 139 = 146!).
    let mut cff2 = vec![
        2, 0, // major=2, minor=0
        5, // hdrSize = 5
        0, 2,   // topDictLength = 2
        146, // integer 7 (146 - 139)
        17,  // CharStrings offset operator
    ];
    cff2.extend_from_slice(&70_000u32.to_be_bytes()); // 32-bit CFF2 CharStrings INDEX count = 70,000!
    cff2.push(1); // offSize
    tables.push((*b"CFF2", cff2));

    // `COLR` v1 header (version = 1)
    let mut colr = vec![0u8; 14];
    colr[0..2].copy_from_slice(&1u16.to_be_bytes());
    tables.push((*b"COLR", colr));

    // `SVG ` minimal header
    tables.push((*b"SVG ", vec![0u8; 10]));

    // `fvar` minimal header
    tables.push((*b"fvar", vec![0u8; 16]));

    // `avar` v2.0 header (major = 2, minor = 0)
    let mut avar = vec![0u8; 12];
    avar[0..2].copy_from_slice(&2u16.to_be_bytes());
    tables.push((*b"avar", avar));

    // Sort tables by tag per SFNT specification.
    tables.sort_by_key(|(tag, _)| *tag);
    let num_tables = tables.len() as u16;
    let header_len = 12 + usize::from(num_tables) * 16;

    let mut out = Vec::new();
    out.extend_from_slice(b"OTTO");
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // searchRange
    out.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
    out.extend_from_slice(&0u16.to_be_bytes()); // rangeShift

    let mut offset = header_len;
    let mut padded_blobs = Vec::new();
    for (tag, data) in &tables {
        let len = data.len() as u32;
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes()); // checksum
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        let pad = (4 - (data.len() % 4)) % 4;
        let mut blob = data.clone();
        blob.resize(data.len() + pad, 0);
        offset += blob.len();
        padded_blobs.push(blob);
    }
    for blob in padded_blobs {
        out.extend_from_slice(&blob);
    }
    out
}

#[test]
fn font_format_capabilities_detects_modern_tables_and_beyond_64k() {
    // Real installed Japanese font inspection.
    let ja_fonts = load_ja_fonts();
    let ja_caps = ja_fonts
        .font_capabilities(FontId(0))
        .expect("inspect Japanese font capabilities");
    assert!(ja_caps.num_glyphs > 1_000);
    assert!(!ja_caps.is_beyond_64k);
    assert!(
        ja_caps.has_vert,
        "Japanese font should advertise OpenType vert feature"
    );

    // Synthetic modern OpenType + Beyond 64K (70,000 glyphs in CFF2) inspection.
    let sfnt = build_synthetic_modern_beyond64k_sfnt();
    let caps = inspect_font_capabilities(&sfnt, 0).expect("inspect synthetic Beyond 64K SFNT");
    assert!(caps.has_cff2);
    assert!(caps.has_colr_v0);
    assert!(caps.has_colr_v1);
    assert!(caps.has_svg);
    assert!(caps.is_variable);
    assert!(caps.has_avar2);
    assert_eq!(caps.num_glyphs, 70_000);
    assert!(caps.is_beyond_64k);
}

#[test]
fn beyond_64k_glyph_id_safe_pdf_bridge_does_not_panic() {
    let fonts = load_ja_fonts();
    let normal = fonts.shape_run(FontId(0), "漢", 12.0);
    let mut mixed_glyphs = normal.glyphs.clone();
    mixed_glyphs.push(ShapedGlyph {
        glyph_id: 70_000, // Beyond 16-bit CIDFont limit (> 65_535)
        cluster: 3,
        x_advance_pt: 12.0,
        y_advance_pt: 0.0,
        x_offset_pt: 0.0,
        y_offset_pt: 0.0,
    });

    let tree = FragmentTree {
        diagnostics: Vec::new(),
        pages: vec![PageFragment {
            page_number: 1,
            display_page_number: 1,
            page_counter_style: None,
            page_name: None,
            size: PageSize::A4,
            margin_pt: PhysicalEdges {
                top: 36.0,
                right: 36.0,
                bottom: 36.0,
                left: 36.0,
            },
            bleed_pt: 0.0,
            marks: PageMarks::default(),
            marks_style: MarkStyle::Western,
            fold_marks_x_pt: Vec::new(),
            baseline_grid_pt: None,
            items: vec![TaggedDrawItem {
                tag: SemanticTag::Paragraph,
                item: DrawItem::TextRun {
                    x: 40.0,
                    baseline_y: 80.0,
                    font_id: FontId(0),
                    font_size_pt: 12.0,
                    color: PaintColor::Rgba(ColorRgba::BLACK),
                    text: "漢字".to_owned(),
                    glyphs: mixed_glyphs,
                    advance_pt: 24.0,
                    rotation_deg: 0.0,
                    href: None,
                    font_variations: Vec::new(),
                    lang: Some("ja".to_owned()),
                },
            }],
        }],
        outlines: Vec::new(),
        anchors: BTreeMap::new(),
        convergence: sorane_typeset::layout::ConvergenceInfo {
            passes: 1,
            converged: true,
        },
        index_entries: Vec::new(),
        reading_progression: WritingMode::HorizontalTb,
    };

    let pdf1 = render_pdf_with_metadata(
        &tree,
        &fonts,
        &PdfOptions {
            standard: PdfStandard::PdfA2b,
            ..PdfOptions::default()
        },
        &PdfMetadata::default(),
    )
    .expect("Beyond 64K glyph_id > 65535 must render safely via outline bridge without panicking");
    let pdf2 = render_pdf_with_metadata(
        &tree,
        &fonts,
        &PdfOptions {
            standard: PdfStandard::PdfA2b,
            ..PdfOptions::default()
        },
        &PdfMetadata::default(),
    )
    .expect("second deterministic Beyond 64K PDF render");
    assert_eq!(pdf1, pdf2);
    assert!(pdf1.starts_with(b"%PDF-"));
}
