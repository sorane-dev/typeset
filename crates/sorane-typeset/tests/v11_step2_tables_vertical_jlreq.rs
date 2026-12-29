// SPDX-License-Identifier: MIT OR Apache-2.0

//! Step 2 (v1.1) integration tests:
//! 1. Table `<caption>` (`caption-side: top | bottom`, inherited from `<table>` or on `<caption>`)
//!    and horizontal-island tables in vertical Japanese documents (`<caption>` + `<tfoot>` + `<colgroup>`).
//! 2. Multi-page repeating `<tfoot>` (`repeated: true` => `SemanticTag::Artifact`, final canonical
//!    `<tfoot>` => `StructuredTableCell`) and deterministic `PdfStandard::PdfA2bUa1` export.
//! 3. `<colgroup>` / `<col>` (`style="width: ..."`, `span`, HTML `width` attr) and single-column
//!    cell `width` hints.
//! 4. Vertical writing-mode per-run `lang` propagation (`DrawItem::TextRun::lang` and PDF/UA-1 `/Lang`).
//! 5. Vertical `float: sidenote` routing cleanly out of inline flow into footnote area + call mark.
//! 6. JLREQ `'〝'`/`'〟'`/`'〞'`, `'〻'`, and `('〳', '〵')`/`('〴', '〵')` rules.

use std::fs;

use sorane_typeset::{
    font::{FontBundle, FontRole},
    ja::{
        JlreqCharClass, VerticalOrientation, classify_jlreq, is_inseparable_pair,
        is_kinsoku_no_end, is_kinsoku_no_start, ruby_overhang_limit_ruby_em, vertical_orientation,
        vertical_yakumono_kerning_em,
    },
    layout::{DrawItem, SemanticTag, TableCellTag, paginate_document},
    pdf::{PdfOptions, PdfStandard},
    prepare_document, render_html_to_pdf,
    style::{LineBreak, TextOrientation},
};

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

fn find_text_y(tree: &sorane_typeset::layout::FragmentTree, needle: &str) -> Option<(usize, f32)> {
    for (pi, page) in tree.pages.iter().enumerate() {
        for ti in &page.items {
            if let DrawItem::TextRun {
                text, baseline_y, ..
            } = &ti.item
                && text.contains(needle)
            {
                return Some((pi, *baseline_y));
            }
        }
    }
    None
}

fn find_text_rect_in_cell(
    tree: &sorane_typeset::layout::FragmentTree,
    needle: &str,
) -> Option<(f32, f32)> {
    for page in &tree.pages {
        for ti in &page.items {
            if let DrawItem::TextRun {
                text,
                x,
                baseline_y,
                ..
            } = &ti.item
                && text.contains(needle)
            {
                // Find the enclosing cell bounds drawn around the text run, either as a
                // filled/stroked `DrawItem::Rect` or as matching top/bottom explicit border
                // `DrawItem::Line` edges (cells with explicit borders and no fill skip
                // emitting an unpainted `Rect`).
                let mut best: Option<(f32, f32)> = None;
                let mut h_lines: Vec<(f32, f32, f32)> = Vec::new();
                for ri in &page.items {
                    match &ri.item {
                        DrawItem::Rect { rect, .. }
                            if rect.w > 0.0
                                && rect.h > 0.0
                                && *x >= rect.x
                                && *x < rect.x + rect.w
                                && *baseline_y >= rect.y
                                && *baseline_y <= rect.y + rect.h =>
                        {
                            match best {
                                Some((_, bw)) if bw <= rect.w => {}
                                _ => best = Some((rect.x, rect.w)),
                            }
                        }
                        DrawItem::Line { x1, y1, x2, y2, .. } if (y1 - y2).abs() < 0.01 => {
                            let lx = x1.min(*x2);
                            let lw = (x2 - x1).abs();
                            if lw > 0.0 && *x >= lx && *x < lx + lw {
                                h_lines.push((lx, lw, *y1));
                            }
                        }
                        _ => {}
                    }
                }
                for &(tx, tw, ty) in &h_lines {
                    if ty > *baseline_y {
                        continue;
                    }
                    let has_bottom = h_lines.iter().any(|&(bx, bw, by)| {
                        by >= *baseline_y && (bx - tx).abs() < 0.5 && (bw - tw).abs() < 0.5
                    });
                    if has_bottom {
                        match best {
                            Some((_, bw)) if bw <= tw => {}
                            _ => best = Some((tx, tw)),
                        }
                    }
                }
                if let Some(found) = best {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn table_captions_top_and_bottom_and_vertical_island_table() {
    let fonts = load_fonts();

    let html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 16mm; }
      table.bot { caption-side: bottom; }
      caption.override-bot { caption-side: bottom; }
    </style></head><body>
      <table>
        <caption>TOP_CAP_DEFAULT</caption>
        <thead><tr><th>H1</th><th>H2</th></tr></thead>
        <tbody><tr><td>BODY_TOP</td><td>Val</td></tr></tbody>
      </table>
      <table class="bot">
        <caption>BOT_CAP_INHERITED</caption>
        <thead><tr><th>H1</th><th>H2</th></tr></thead>
        <tbody><tr><td>BODY_BOT</td><td>Val</td></tr></tbody>
      </table>
      <table>
        <caption class="override-bot">BOT_CAP_LOCAL</caption>
        <tbody><tr><td>BODY_LOC</td><td>Val</td></tr></tbody>
      </table>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let (p_tc, y_tc) = find_text_y(&tree, "TOP_CAP_DEFAULT").expect("top caption rendered");
    let (p_bt, y_bt) = find_text_y(&tree, "BODY_TOP").expect("top table body rendered");
    assert_eq!(p_tc, p_bt);
    assert!(
        y_tc < y_bt,
        "default caption-side: top must appear above body (y_tc={y_tc}, y_bt={y_bt})"
    );

    let (p_bc, y_bc) = find_text_y(&tree, "BOT_CAP_INHERITED").expect("bottom caption rendered");
    let (p_bb, y_bb) = find_text_y(&tree, "BODY_BOT").expect("bottom table body rendered");
    assert_eq!(p_bc, p_bb);
    assert!(
        y_bc > y_bb,
        "inherited caption-side: bottom must appear below body (y_bc={y_bc}, y_bb={y_bb})"
    );

    let (p_lc, y_lc) = find_text_y(&tree, "BOT_CAP_LOCAL").expect("local bottom caption rendered");
    let (p_lb, y_lb) = find_text_y(&tree, "BODY_LOC").expect("local table body rendered");
    assert_eq!(p_lc, p_lb);
    assert!(
        y_lc > y_lb,
        "local caption-side: bottom must appear below body (y_lc={y_lc}, y_lb={y_lb})"
    );

    // Horizontal-island table inside vertical Japanese document: caption + colgroup + tfoot.
    let vert_html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 16mm; }
      html { writing-mode: vertical-rl; }
    </style></head><body>
      <p>縦書き本文の途中に配置する表。</p>
      <table>
        <caption>表題テスト</caption>
        <colgroup><col style="width: 40pt;"><col style="width: 90pt;"></colgroup>
        <thead><tr><th>項目</th><th>内容</th></tr></thead>
        <tbody><tr><td>甲</td><td>説明文</td></tr></tbody>
        <tfoot><tr><td>合計</td><td>一件</td></tr></tfoot>
      </table>
    </body></html>"#;

    let vdoc = prepare_document(vert_html, &[]);
    let vtree = paginate_document(&vdoc, &fonts).unwrap();
    let (_, y_vcap) = find_text_y(&vtree, "表題テスト").expect("vertical island caption rendered");
    let (_, y_vfoot) = find_text_y(&vtree, "合計").expect("vertical island tfoot rendered");
    assert!(
        y_vcap < y_vfoot,
        "vertical island caption must appear above tfoot (y_vcap={y_vcap}, y_vfoot={y_vfoot})"
    );
}

#[test]
fn multipage_table_repeats_tfoot_with_artifact_tagging_and_pdfua() {
    let fonts = load_fonts();

    let mut rows = String::new();
    for i in 1..=28 {
        rows.push_str(&format!(
            "<tr><td>Row {i}</td><td>Multi-page table body cell content #{i}</td></tr>"
        ));
    }
    let html = format!(
        r#"<!doctype html><html lang="en"><head><style>
          @page {{ size: A5; margin: 16mm; }}
          table {{ border-collapse: collapse; width: 100%; }}
          th, td {{ border: 0.5pt solid #778; padding: 3pt 5pt; }}
        </style></head><body>
          <table>
            <thead><tr><th scope="col">ID</th><th scope="col">Description</th></tr></thead>
            <tbody>{rows}</tbody>
            <tfoot><tr><td>SUM</td><td>FOOTER_SENTINEL</td></tr></tfoot>
          </table>
        </body></html>"#
    );

    let opts = PdfOptions {
        title: Some("Repeating Tfoot Test".to_owned()),
        lang: Some("en".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfA2bUa1,
        ..Default::default()
    };
    let (tree, pdf_a) = render_html_to_pdf(&html, &[], &fonts, &opts).unwrap();
    let (_, pdf_b) = render_html_to_pdf(&html, &[], &fonts, &opts).unwrap();
    assert_eq!(pdf_a, pdf_b, "PDF/A-2b+UA-1 output must be deterministic");
    assert!(
        tree.pages.len() >= 2,
        "expected table to span >= 2 pages, got {}",
        tree.pages.len()
    );

    let mut footer_occurrences = Vec::new();
    for (pi, page) in tree.pages.iter().enumerate() {
        for ti in &page.items {
            if let DrawItem::TextRun { text, .. } = &ti.item
                && text.contains("FOOTER_SENTINEL")
            {
                footer_occurrences.push((pi, ti.tag.clone()));
            }
        }
    }
    assert!(
        footer_occurrences.len() >= 2,
        "expected tfoot to repeat on every page, got {footer_occurrences:?}"
    );
    // Repeated copies before the last page must carry `repeated: true` (mapped to Artifact in PDF).
    for (pi, tag) in &footer_occurrences[..footer_occurrences.len() - 1] {
        assert!(
            matches!(
                tag,
                SemanticTag::StructuredTableCell(TableCellTag { repeated: true, .. })
            ),
            "non-final repeated tfoot on page {} must have repeated: true, got {tag:?}",
            pi + 1
        );
    }
    let last_tag = &footer_occurrences.last().unwrap().1;
    assert!(
        matches!(
            last_tag,
            SemanticTag::StructuredTableCell(TableCellTag {
                repeated: false,
                ..
            })
        ),
        "final canonical tfoot must have repeated: false, got {last_tag:?}"
    );
}

#[test]
fn colgroup_col_and_cell_width_hints_control_column_geometry() {
    let fonts = load_fonts();

    let html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A4; margin: 20mm; }
      table { width: 400pt; border-collapse: collapse; }
      th, td { border: 0.5pt solid #889; padding: 3pt; }
    </style></head><body>
      <table id="t1">
        <colgroup>
          <col style="width: 60pt;">
          <col span="2" width="20%">
          <col>
        </colgroup>
        <tbody>
          <tr>
            <td>COL_A</td>
            <td>COL_B</td>
            <td>COL_C</td>
            <td>COL_D</td>
          </tr>
        </tbody>
      </table>
      <table id="t2">
        <tbody>
          <tr>
            <td style="width: 80pt;">CELL_A</td>
            <td>CELL_B</td>
          </tr>
        </tbody>
      </table>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let (xa, wa) = find_text_rect_in_cell(&tree, "COL_A").expect("COL_A cell");
    let (xb, wb) = find_text_rect_in_cell(&tree, "COL_B").expect("COL_B cell");
    let (xc, wc) = find_text_rect_in_cell(&tree, "COL_C").expect("COL_C cell");
    let (xd, wd) = find_text_rect_in_cell(&tree, "COL_D").expect("COL_D cell");

    assert!(
        (wa - 60.0).abs() < 1.5,
        "col 1 should be ~60pt wide, got {wa}"
    );
    assert!(
        (wb - 80.0).abs() < 1.5 && (wc - 80.0).abs() < 1.5,
        "col 2 & 3 (span=2 width=20% of 400pt) should be ~80pt wide, got {wb}, {wc}"
    );
    assert!(
        (wd - 180.0).abs() < 1.5,
        "col 4 (flex remainder) should be ~180pt wide, got {wd}"
    );
    assert!((xb - (xa + wa)).abs() < 1.0);
    assert!((xc - (xb + wb)).abs() < 1.0);
    assert!((xd - (xc + wc)).abs() < 1.0);
    assert!(
        wa + wb + wc + wd <= 401.0,
        "total columns must stay within table_w=400pt"
    );

    let (_, cwa) = find_text_rect_in_cell(&tree, "CELL_A").expect("CELL_A cell");
    let (_, cwb) = find_text_rect_in_cell(&tree, "CELL_B").expect("CELL_B cell");
    assert!(
        (cwa - 80.0).abs() < 1.5,
        "single-col cell width hint should yield ~80pt, got {cwa}"
    );
    assert!(
        (cwb - 320.0).abs() < 1.5,
        "remaining flex col should yield ~320pt, got {cwb}"
    );
}

#[test]
fn vertical_lang_propagation_and_pdfua_lang_tags() {
    let fonts = load_fonts();

    let html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 16mm; }
      html { writing-mode: vertical-rl; }
    </style></head><body>
      <p>日本語 <span lang="en">Rust</span> です。</p>
      <p lang="zh">中文测试</p>
    </body></html>"#;

    let opts = PdfOptions {
        title: Some("Vertical Lang Audit".to_owned()),
        lang: Some("ja".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfUa1,
        ..Default::default()
    };
    let (tree, pdf) = render_html_to_pdf(html, &[], &fonts, &opts).unwrap();

    let mut saw_en = false;
    let mut saw_zh = false;
    for page in &tree.pages {
        for ti in &page.items {
            if let DrawItem::TextRun { text, lang, .. } = &ti.item {
                if text.contains("Rust") {
                    assert_eq!(lang.as_deref(), Some("en"), "expected lang=en on Rust run");
                    saw_en = true;
                }
                if text.contains("中文") {
                    assert_eq!(lang.as_deref(), Some("zh"), "expected lang=zh on 中文 run");
                    saw_zh = true;
                }
            }
        }
    }
    assert!(saw_en, "did not find vertical Rust run with lang=en");
    assert!(saw_zh, "did not find vertical 中文 run with lang=zh");
    assert!(
        contains_bytes(&pdf, b"/Lang(en)"),
        "PDF/UA-1 must embed /Lang(en) for vertical span"
    );
    assert!(
        contains_bytes(&pdf, b"/Lang(zh)"),
        "PDF/UA-1 must embed /Lang(zh) for vertical paragraph"
    );
}

#[test]
fn vertical_sidenote_extracts_from_inline_flow() {
    let fonts = load_fonts();

    let html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 16mm; }
      html { writing-mode: vertical-rl; }
      .sn { float: sidenote; }
    </style></head><body>
      <p>本文の開始<span class="sn">SIDENOTE_ONLY_IN_NOTE</span>本文の続き。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let mut body_has_sidenote = false;
    let mut note_has_sidenote = false;
    for page in &tree.pages {
        for ti in &page.items {
            if let DrawItem::TextRun { text, .. } = &ti.item
                && text.contains("SIDENOTE_ONLY_IN_NOTE")
            {
                if matches!(ti.tag, SemanticTag::Footnote) {
                    note_has_sidenote = true;
                } else {
                    body_has_sidenote = true;
                }
            }
        }
    }
    assert!(
        !body_has_sidenote,
        "vertical sidenote text must not leak inline inside body paragraph"
    );
    assert!(
        note_has_sidenote,
        "vertical sidenote text must be routed to footnote area with SemanticTag::Footnote"
    );
}

#[test]
fn jlreq_double_prime_quotes_and_iteration_marks() {
    for ch in ['〝', '〞', '〟'] {
        assert_eq!(
            vertical_orientation(ch, TextOrientation::Mixed),
            VerticalOrientation::TransformedUpright,
            "{ch:?} must be TransformedUpright"
        );
    }
    assert_eq!(classify_jlreq('〝'), JlreqCharClass::OpeningBracket);
    assert_eq!(classify_jlreq('〞'), JlreqCharClass::ClosingBracket);
    assert_eq!(classify_jlreq('〟'), JlreqCharClass::ClosingBracket);
    assert!(is_kinsoku_no_end('〝'));
    assert!(is_kinsoku_no_start('〞', LineBreak::Strict));
    assert!(is_kinsoku_no_start('〟', LineBreak::Strict));
    assert!(
        vertical_yakumono_kerning_em('〟', '〝') < 0.0,
        "consecutive 〟〝 must compress vertically"
    );

    assert_eq!(classify_jlreq('〻'), JlreqCharClass::FullwidthIdeograph);
    assert_eq!(ruby_overhang_limit_ruby_em('〻'), 0.5);

    assert!(is_inseparable_pair('〳', '〵'));
    assert!(is_inseparable_pair('〴', '〵'));
}
