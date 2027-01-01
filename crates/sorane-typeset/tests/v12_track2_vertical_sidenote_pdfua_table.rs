// SPDX-License-Identifier: MIT OR Apache-2.0

//! Track 2 (v1.2) regression tests:
//! 1. Vertical `float: sidenote` top-margin placement (頭注) with X-axis collision avoidance
//!    in both `vertical-rl` and `vertical-lr`.
//! 2. Vertical `float: sidenote` narrow top-margin fallback to the bottom footnote area.
//! 3. PDF/UA-1 and PDF/A-2b+UA-1 table structure tags: `Caption` (always first child of
//!    `Table`, even for `caption-side: bottom`), `THead`, `TBody` (keeping `<th scope="row">`
//!    rows in `TBody`), and `TFoot` (including multi-page repeating `<thead>`/`<tfoot>` and
//!    empty/hidden footer rows), plus byte-identical determinism.

use std::{fs, sync::Arc};

use hayro::hayro_syntax::{
    Pdf,
    object::{Array, Dict, Name, Object},
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::{PdfOptions, PdfStandard},
    prepare_document, render_html_to_pdf,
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

#[derive(Debug, Clone)]
struct StructNode {
    role: String,
    children: Vec<StructNode>,
}

impl StructNode {
    fn find_all<'a>(&'a self, role: &str, out: &mut Vec<&'a StructNode>) {
        if self.role == role {
            out.push(self);
        }
        for child in &self.children {
            child.find_all(role, out);
        }
    }
}

fn read_struct_node(dict: &Dict<'_>) -> Option<StructNode> {
    let role = dict
        .get::<Name<'_>>(b"S")
        .map(|n| String::from_utf8_lossy(n.as_ref()).into_owned())?;
    let mut children = Vec::new();
    if let Some(arr) = dict.get::<Array<'_>>(b"K") {
        for obj in arr.iter::<Object<'_>>() {
            if let Object::Dict(child_dict) = obj
                && let Some(node) = read_struct_node(&child_dict)
            {
                children.push(node);
            }
        }
    } else if let Some(child_dict) = dict.get::<Dict<'_>>(b"K")
        && let Some(node) = read_struct_node(&child_dict)
    {
        children.push(node);
    }
    Some(StructNode { role, children })
}

fn parse_struct_tree(pdf_bytes: &[u8]) -> StructNode {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let root: Dict<'_> = pdf
        .xref()
        .get(pdf.xref().root_id())
        .expect("PDF catalog root");
    let struct_root: Dict<'_> = root
        .get(b"StructTreeRoot")
        .expect("Tagged PDF must contain /StructTreeRoot");
    let mut root_children = Vec::new();
    if let Some(arr) = struct_root.get::<Array<'_>>(b"K") {
        for obj in arr.iter::<Object<'_>>() {
            if let Object::Dict(d) = obj
                && let Some(node) = read_struct_node(&d)
            {
                root_children.push(node);
            }
        }
    } else if let Some(d) = struct_root.get::<Dict<'_>>(b"K")
        && let Some(node) = read_struct_node(&d)
    {
        root_children.push(node);
    }
    StructNode {
        role: "StructTreeRoot".to_owned(),
        children: root_children,
    }
}

#[test]
fn ua_heading_depth_resets_after_returning_to_a_higher_level() {
    let fonts = load_fonts();
    let opts = PdfOptions {
        standard: PdfStandard::PdfA3bUa1,
        title: Some("Heading regression".into()),
        lang: Some("ja".into()),
        ..PdfOptions::default()
    };
    for (name, tail, expect_h3) in [
        ("nested", "<h3>Detail</h3>", true),
        ("new chapter", "<h1>Two</h1><h3>Detail</h3>", false),
        (
            "new page",
            "<h1 style='break-before:page'>Two</h1><h3>New <em>detail</em></h3>",
            false,
        ),
        (
            "generated index",
            "<h1>索引</h1><section role='doc-index'><h2 style='display:none'>項目</h2></section>",
            false,
        ),
        (
            "nested index",
            "<h1>索引</h1><section role='doc-index'><h2>項目</h2></section>",
            true,
        ),
    ] {
        let html = format!(
            "<html lang='ja'><body><h1>One</h1><h2>Section</h2><p><span data-index='あす'>あす</span></p>{tail}</body></html>"
        );
        let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &opts).unwrap();
        assert!(
            tree.pages
                .iter()
                .flat_map(|p| &p.items)
                .any(|i| matches!(i.tag, SemanticTag::Heading(3))),
            "{name}: expected a raw H3"
        );
        let root = parse_struct_tree(&pdf);
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        root.find_all("H2", &mut h2);
        root.find_all("H3", &mut h3);
        assert!(!h2.is_empty(), "{name}: expected H2");
        assert_eq!(!h3.is_empty(), expect_h3, "{name}");
    }
}

fn footnote_run_bounds(
    page: &sorane_typeset::layout::PageFragment,
    needle: &str,
) -> Option<(f32, f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut matched = String::new();
    let mut runs = Vec::new();
    for ti in &page.items {
        if ti.tag == SemanticTag::Footnote
            && let DrawItem::TextRun {
                text,
                x,
                baseline_y,
                advance_pt,
                ..
            } = &ti.item
        {
            runs.push((text.as_str(), *x, *x + *advance_pt, *baseline_y));
            matched.push_str(text);
        }
    }
    let start = matched.find(needle)?;
    let end = start + needle.len();
    let mut offset = 0usize;
    for (text, x0, x1, y) in runs {
        let next = offset + text.len();
        if next > start && offset < end {
            min_x = min_x.min(x0);
            max_x = max_x.max(x1);
            min_y = min_y.min(y);
        }
        offset = next;
    }
    (min_x.is_finite()).then_some((min_x, max_x, min_y))
}

#[test]
fn vertical_sidenote_headnote_top_margin_and_collision_avoidance() {
    let fonts = load_fonts();

    // vertical-rl: columns progress right-to-left, second headnote must shift leftward.
    let html_rl = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
@page { size: A5; margin: 24mm 16mm 16mm 16mm; }
html { writing-mode: vertical-rl; font-size: 10pt; }
p { margin: 0; }
.sn { float: sidenote; font-size: 7pt; }
</style>
</head>
<body>
<p>あいうえおかきくけこさしすせそ<span class="sn">頭注甲</span>たちつてとなにぬねのはひふへほ<span class="sn">頭注乙</span>まみむめもやゆよらりるれろ</p>
</body>
</html>"#;
    let doc_rl = prepare_document(html_rl, &[]);
    let tree_rl = paginate_document(&doc_rl, &fonts).expect("paginate vertical-rl");
    let page_rl = &tree_rl.pages[0];
    let top_margin_pt = 24.0 * 72.0 / 25.4;

    let (x1_min, x1_max, y1) =
        footnote_run_bounds(page_rl, "頭注甲").expect("first vertical-rl headnote missing");
    let (x2_min, x2_max, y2) =
        footnote_run_bounds(page_rl, "頭注乙").expect("second vertical-rl headnote missing");

    assert!(
        y1 >= 8.0 && y1 < top_margin_pt,
        "headnote 1 should sit inside top margin (y={y1}, top_margin={top_margin_pt})"
    );
    assert!(
        y2 >= 8.0 && y2 < top_margin_pt,
        "headnote 2 should sit inside top margin (y={y2}, top_margin={top_margin_pt})"
    );
    assert!(
        x2_max <= x1_min + 0.5,
        "vertical-rl headnotes must not overlap horizontally: note1=[{x1_min},{x1_max}], note2=[{x2_min},{x2_max}]"
    );

    // vertical-lr: columns progress left-to-right, second headnote must shift rightward.
    let html_lr = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
@page { size: A5; margin: 24mm 16mm 16mm 16mm; }
html { writing-mode: vertical-lr; font-size: 10pt; }
p { margin: 0; }
.sn { float: sidenote; font-size: 7pt; }
</style>
</head>
<body>
<p>あいうえおかきくけこさしすせそ<span class="sn">頭注丙</span>たちつてとなにぬねのはひふへほ<span class="sn">頭注丁</span>まみむめもやゆよらりるれろ</p>
</body>
</html>"#;
    let doc_lr = prepare_document(html_lr, &[]);
    let tree_lr = paginate_document(&doc_lr, &fonts).expect("paginate vertical-lr");
    let page_lr = &tree_lr.pages[0];

    let (lx1_min, lx1_max, ly1) =
        footnote_run_bounds(page_lr, "頭注丙").expect("first vertical-lr headnote missing");
    let (lx2_min, lx2_max, ly2) =
        footnote_run_bounds(page_lr, "頭注丁").expect("second vertical-lr headnote missing");

    assert!(
        ly1 >= 8.0 && ly1 < top_margin_pt,
        "vertical-lr headnote 1 should sit inside top margin (y={ly1}, top_margin={top_margin_pt})"
    );
    assert!(
        ly2 >= 8.0 && ly2 < top_margin_pt,
        "vertical-lr headnote 2 should sit inside top margin (y={ly2}, top_margin={top_margin_pt})"
    );
    assert!(
        lx2_min >= lx1_max - 0.5,
        "vertical-lr headnotes must not overlap horizontally: note1=[{lx1_min},{lx1_max}], note2=[{lx2_min},{lx2_max}]"
    );
}

#[test]
fn vertical_sidenote_narrow_top_margin_falls_back_to_bottom_footnote_area() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
@page { size: A5; margin: 18pt 40pt 40pt 40pt; }
html { writing-mode: vertical-rl; font-size: 10pt; }
p { margin: 0; }
.sn { float: sidenote; font-size: 7pt; }
</style>
</head>
<body>
<p>本文のテストです。<span class="sn">下部退避注記</span>続きの文章です。</p>
</body>
</html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate narrow margin");
    let page = &tree.pages[0];
    let (_x0, _x1, y) =
        footnote_run_bounds(page, "下部退避注記").expect("fallback sidenote missing");
    assert!(
        y > page.size.height_pt - 40.0 - 80.0,
        "narrow top margin sidenote must fall back to bottom footnote area (y={y}, page_h={})",
        page.size.height_pt
    );
}

#[test]
fn pdfua1_table_caption_thead_tbody_tfoot_structure() {
    let fonts = load_fonts();
    let mut long_rows = String::new();
    for i in 1..=26 {
        long_rows.push_str(&format!(
            "<tr><th scope=\"row\">R{i}</th><td>Value {i}</td></tr>\n"
        ));
    }
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
@page {{ size: A5; margin: 16mm; }}
table {{ width: 100%; border-collapse: collapse; margin-bottom: 12pt; }}
th, td {{ border: 0.5pt solid #888; padding: 3pt; }}
caption.bottom {{ caption-side: bottom; }}
</style>
</head>
<body>
<h1>Table Structure Test</h1>
<table id="t1">
  <caption>Top Caption</caption>
  <thead><tr><th>Item</th><th>Amount</th></tr></thead>
  <tbody>
    <tr><th scope="row">Row A</th><td>100</td></tr>
    <tr><th scope="row">Row B</th><td>200</td></tr>
  </tbody>
  <tfoot><tr><td>Total</td><td>300</td></tr></tfoot>
</table>
<table id="t2">
  <caption class="bottom">Bottom Caption</caption>
  <thead><tr><th>Key</th><th>Val</th></tr></thead>
  <tbody>
    {long_rows}
  </tbody>
  <tfoot><tr><td>Summary</td><td>End</td></tr></tfoot>
</table>
<table id="t3">
  <thead><tr><th>Col 1</th><th>Col 2</th></tr></thead>
  <tbody><tr><td>X</td><td>Y</td></tr></tbody>
  <tfoot><tr><td></td><td></td></tr></tfoot>
</table>
</body>
</html>"#
    );

    for std in [PdfStandard::PdfUa1, PdfStandard::PdfA2bUa1] {
        let opts = PdfOptions {
            standard: std,
            tagged: true,
            title: Some("Table Structure Test".to_owned()),
            lang: Some("en".to_owned()),
            ..Default::default()
        };
        let (_tree_a, pdf_a) = render_html_to_pdf(&html, &[], &fonts, &opts)
            .unwrap_or_else(|e| panic!("PDF export failed for {std:?}: {e}"));
        let (_tree_b, pdf_b) = render_html_to_pdf(&html, &[], &fonts, &opts)
            .unwrap_or_else(|e| panic!("second PDF export failed for {std:?}: {e}"));
        assert_eq!(
            pdf_a, pdf_b,
            "PDF output must be byte-identical for {std:?}"
        );

        let root = parse_struct_tree(&pdf_a);
        let mut tables = Vec::new();
        root.find_all("Table", &mut tables);
        assert_eq!(
            tables.len(),
            3,
            "expected 3 Table structure elements for {std:?}, found {}",
            tables.len()
        );

        // Table 1: top caption, thead, tbody (containing th scope="row"), tfoot.
        let t1_roles: Vec<&str> = tables[0].children.iter().map(|c| c.role.as_str()).collect();
        assert_eq!(
            t1_roles,
            vec!["Caption", "THead", "TBody", "TFoot"],
            "table 1 child roles mismatch for {std:?}: {t1_roles:?}"
        );
        assert_eq!(
            tables[0].children[2].children.len(),
            2,
            "table 1 TBody must keep both <th scope=row> rows ({std:?})"
        );

        // Table 2: bottom caption MUST still be FIRST child inside Table (PDF/UA-1 Clause 7.5),
        // and multi-page repeated thead/tfoot must produce single THead/TBody/TFoot sections.
        let t2_roles: Vec<&str> = tables[1].children.iter().map(|c| c.role.as_str()).collect();
        assert_eq!(
            t2_roles,
            vec!["Caption", "THead", "TBody", "TFoot"],
            "table 2 (bottom caption + multi-page) child roles mismatch for {std:?}: {t2_roles:?}"
        );
        assert_eq!(
            tables[1].children[2].children.len(),
            26,
            "table 2 TBody must contain all 26 body rows ({std:?})"
        );

        // Table 3: empty <tfoot> row must still be grouped under TFoot.
        let t3_roles: Vec<&str> = tables[2].children.iter().map(|c| c.role.as_str()).collect();
        assert_eq!(
            t3_roles,
            vec!["THead", "TBody", "TFoot"],
            "table 3 (empty tfoot) child roles mismatch for {std:?}: {t3_roles:?}"
        );
    }
}
