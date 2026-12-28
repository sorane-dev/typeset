// SPDX-License-Identifier: MIT OR Apache-2.0

//! Track 1 (v1.2) CSS fidelity regression tests:
//! 1. `table-layout: fixed`, `border-collapse: separate | collapse`, `border-spacing`,
//!    and cell `vertical-align: top | middle | bottom`.
//! 2. `text-transform` (`uppercase` / `lowercase` / `capitalize` / `full-width`) and
//!    `white-space: pre-line` in both horizontal and `vertical-rl` modes.
//! 3. `quotes`, `<q>` nesting (`lang="en"`, `lang="ja"`, custom, `none`), and `vertical-rl`.
//! 4. `visibility: hidden` reserving space while skipping hidden draws and allowing
//!    `visibility: visible` children.
//! 5. `aspect-ratio` on replaced images, auto-height block divs, and `taffy` flex items.
//! 6. `footnote-display: inline | compact | block` horizontal packing and multi-line fallback.

use std::fs;

use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, paginate_document},
    prepare_document,
};

const TINY_PNG_DATA_URI: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR42mP8z8AARAwMDAwMABoAAwH5i19MAAAAAElFTkSuQmCC";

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

fn all_text_runs(
    tree: &sorane_typeset::layout::FragmentTree,
) -> Vec<(String, f32, f32, SemanticTag)> {
    let mut out = Vec::new();
    for page in &tree.pages {
        for ti in &page.items {
            if let DrawItem::TextRun {
                text,
                x,
                baseline_y,
                ..
            } = &ti.item
            {
                out.push((text.clone(), *x, *baseline_y, ti.tag.clone()));
            }
        }
    }
    out
}

fn joined_text(tree: &sorane_typeset::layout::FragmentTree) -> String {
    all_text_runs(tree)
        .into_iter()
        .map(|(t, _, _, _)| t)
        .collect::<Vec<_>>()
        .join("")
}

fn find_text_rect(
    tree: &sorane_typeset::layout::FragmentTree,
    needle: &str,
) -> Option<sorane_typeset::layout::RectPt> {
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
                let mut best: Option<sorane_typeset::layout::RectPt> = None;
                for ri in &page.items {
                    if let DrawItem::Rect { rect, .. } = &ri.item
                        && rect.w > 0.0
                        && rect.h > 0.0
                        && *x >= rect.x
                        && *x < rect.x + rect.w
                        && *baseline_y >= rect.y
                        && *baseline_y <= rect.y + rect.h
                        && best.is_none_or(|b| rect.w * rect.h < b.w * b.h)
                    {
                        best = Some(*rect);
                    }
                }
                return best;
            }
        }
    }
    None
}

#[test]
fn table_layout_fixed_border_spacing_and_vertical_align() {
    let fonts = load_fonts();
    let html = r#"<!doctype html><html><head><style>
      @page { size: A4; margin: 40pt; }
      table.fixed {
        width: 300pt;
        table-layout: fixed;
        border-collapse: collapse;
        border: 1.5pt solid #224466;
      }
      table.spaced {
        width: 240pt;
        table-layout: fixed;
        border-collapse: separate;
        border-spacing: 8pt 6pt;
      }
      table.valign { width: 360pt; table-layout: fixed; }
      td.top { vertical-align: top; }
      td.mid { vertical-align: middle; }
      td.bot { vertical-align: bottom; }
    </style></head><body>
      <table class="fixed">
        <tr>
          <td>LONGLONGLONGLONGLONGLONGLONG</td>
          <td>S</td>
          <td>M</td>
        </tr>
      </table>
      <table class="spaced">
        <tr><td>A1</td><td>B1</td></tr>
        <tr><td>A2</td><td>B2</td></tr>
      </table>
      <table class="valign">
        <tr>
          <td class="top">VTOP</td>
          <td class="mid">VMID</td>
          <td class="bot">VBOT</td>
          <td>L1<br>L2<br>L3<br>L4<br>L5<br>L6</td>
        </tr>
      </table>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");

    let r_long = find_text_rect(&tree, "LONGLONG").expect("fixed col 1 rect");
    let r_s = find_text_rect(&tree, "S").expect("fixed col 2 rect");
    assert!(
        (r_long.w - r_s.w).abs() < 1.0 && (r_long.w - 100.0).abs() < 1.5,
        "expected equal 100pt columns in table-layout: fixed, got {} and {}",
        r_long.w,
        r_s.w
    );

    let r_a1 = find_text_rect(&tree, "A1").expect("A1 rect");
    let r_b1 = find_text_rect(&tree, "B1").expect("B1 rect");
    let r_a2 = find_text_rect(&tree, "A2").expect("A2 rect");
    let h_gap = r_b1.x - (r_a1.x + r_a1.w);
    let v_gap = r_a2.y - (r_a1.y + r_a1.h);
    assert!(
        (h_gap - 8.0).abs() < 0.5,
        "expected 8pt horizontal border-spacing, got {h_gap}"
    );
    assert!(
        (v_gap - 6.0).abs() < 0.5,
        "expected 6pt vertical border-spacing, got {v_gap}"
    );

    let runs = all_text_runs(&tree);
    let y_top = runs.iter().find(|r| r.0.contains("VTOP")).unwrap().2;
    let y_mid = runs.iter().find(|r| r.0.contains("VMID")).unwrap().2;
    let y_bot = runs.iter().find(|r| r.0.contains("VBOT")).unwrap().2;
    assert!(
        y_top + 10.0 < y_mid && y_mid + 10.0 < y_bot,
        "expected top < middle < bottom baselines, got top={y_top}, mid={y_mid}, bot={y_bot}"
    );
}

#[test]
fn text_transform_and_white_space_pre_line_horizontal_and_vertical() {
    let fonts = load_fonts();
    let html_h = r#"<!doctype html><html><head><style>
      @page { size: A4; margin: 40pt; }
      .up { text-transform: uppercase; }
      .lo { text-transform: lowercase; }
      .cap { text-transform: capitalize; }
      .fw { text-transform: full-width; }
      .pl { white-space: pre-line; }
    </style></head><body>
      <p class="up">hello world</p>
      <p class="lo">HELLO WORLD</p>
      <p class="cap">hello rust-world</p>
      <p class="fw">AB 12</p>
      <p class="pl">lineone    spaced
linetwo</p>
    </body></html>"#;
    let doc_h = prepare_document(html_h, &[]);
    let tree_h = paginate_document(&doc_h, &fonts).expect("paginate horizontal");
    let txt_h = joined_text(&tree_h);
    assert!(txt_h.contains("HELLO WORLD"), "uppercase missing: {txt_h}");
    assert!(txt_h.contains("hello world"), "lowercase missing: {txt_h}");
    assert!(
        txt_h.contains("Hello Rust-World"),
        "capitalize missing: {txt_h}"
    );
    assert!(
        txt_h.contains("ＡＢ\u{3000}１２"),
        "full-width missing: {txt_h}"
    );
    let runs_h = all_text_runs(&tree_h);
    let y1 = runs_h
        .iter()
        .find(|r| r.0.contains("lineone"))
        .expect("lineone")
        .2;
    let y2 = runs_h
        .iter()
        .find(|r| r.0.contains("linetwo"))
        .expect("linetwo")
        .2;
    assert!(y2 > y1 + 5.0, "expected pre-line break: y1={y1}, y2={y2}");
    let lineone_text: String = runs_h
        .iter()
        .filter(|r| (r.2 - y1).abs() < 0.5)
        .map(|r| r.0.as_str())
        .collect();
    assert!(
        !lineone_text.contains("    "),
        "expected collapsed intra-line spaces in pre-line, got {lineone_text:?}"
    );

    let html_v = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A4; margin: 40pt; }
      html { writing-mode: vertical-rl; }
      .up { text-transform: uppercase; }
      .pl { white-space: pre-line; }
    </style></head><body>
      <p class="up">abc</p>
      <p class="pl">一二
三四</p>
    </body></html>"#;
    let doc_v = prepare_document(html_v, &[]);
    let tree_v = paginate_document(&doc_v, &fonts).expect("paginate vertical");
    let txt_v = joined_text(&tree_v);
    assert!(txt_v.contains("ABC"), "vertical uppercase missing: {txt_v}");
    let runs_v = all_text_runs(&tree_v);
    let x1 = runs_v.iter().find(|r| r.0.contains('一')).expect("一").1;
    let x2 = runs_v.iter().find(|r| r.0.contains('三')).expect("三").1;
    assert!(
        x2 < x1 - 4.0,
        "expected vertical pre-line column break (right-to-left): x1={x1}, x2={x2}"
    );
}

#[test]
fn quotes_and_q_nesting_localized_and_custom() {
    let fonts = load_fonts();
    let html_en = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A4; margin: 40pt; }
      .custom { quotes: "«" "»" "‹" "›"; }
      .none { quotes: none; }
    </style></head><body>
      <p><q>outer <q>inner</q> end</q></p>
      <p class="custom"><q>a <q>b</q></q></p>
      <p class="none"><q>plain</q></p>
    </body></html>"#;
    let doc_en = prepare_document(html_en, &[]);
    let tree_en = paginate_document(&doc_en, &fonts).expect("paginate en");
    let txt_en = joined_text(&tree_en);
    assert!(
        txt_en.contains("\u{201C}outer \u{2018}inner\u{2019} end\u{201D}"),
        "expected en nested quotes, got: {txt_en}"
    );
    assert!(
        txt_en.contains("«a ‹b›»"),
        "expected custom quotes, got: {txt_en}"
    );
    assert!(
        txt_en.contains("plain") && !txt_en.contains("\u{201C}plain"),
        "expected quotes: none, got: {txt_en}"
    );

    let html_ja = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A4; margin: 40pt; }
      html { writing-mode: vertical-rl; }
    </style></head><body>
      <p><q>外<q>内</q>終</q></p>
    </body></html>"#;
    let doc_ja = prepare_document(html_ja, &[]);
    let tree_ja = paginate_document(&doc_ja, &fonts).expect("paginate ja");
    let txt_ja = joined_text(&tree_ja);
    assert!(
        txt_ja.contains("「外『内』終」"),
        "expected ja vertical nested quotes, got: {txt_ja}"
    );
}

#[test]
fn visibility_hidden_reserves_space_and_allows_visible_child() {
    let fonts = load_fonts();
    let html_ref = r#"<!doctype html><html><head><style>
      @page { size: A4; margin: 40pt; }
      p { margin: 8pt 0; font-size: 12pt; }
      img { display: block; width: 80pt; height: 40pt; }
    </style></head><body>
      <p>HIDDEN_LINE <span style="visibility: visible;">STILL_VISIBLE</span></p>
      <img src="" alt="" style="width: 80pt; height: 40pt;">
      <p>AFTER_BLOCK</p>
    </body></html>"#
        .replace("src=\"\"", &format!("src=\"{TINY_PNG_DATA_URI}\""));

    let html_hid = html_ref
        .replace(
            "<p>HIDDEN_LINE",
            "<p style=\"visibility: hidden;\">HIDDEN_LINE",
        )
        .replace("<img src=", "<img style=\"visibility: hidden;\" src=");

    let tree_ref = paginate_document(&prepare_document(&html_ref, &[]), &fonts).expect("ref");
    let tree_hid = paginate_document(&prepare_document(&html_hid, &[]), &fonts).expect("hid");

    let y_ref = all_text_runs(&tree_ref)
        .into_iter()
        .find(|r| r.0.contains("AFTER_BLOCK"))
        .expect("ref AFTER")
        .2;
    let y_hid = all_text_runs(&tree_hid)
        .into_iter()
        .find(|r| r.0.contains("AFTER_BLOCK"))
        .expect("hid AFTER")
        .2;
    assert!(
        (y_ref - y_hid).abs() < 0.5,
        "hidden elements must reserve identical space: ref={y_ref}, hid={y_hid}"
    );
    let txt_hid = joined_text(&tree_hid);
    assert!(
        !txt_hid.contains("HIDDEN_LINE"),
        "HIDDEN_LINE must not be drawn: {txt_hid}"
    );
    assert!(
        txt_hid.contains("STILL_VISIBLE"),
        "visibility: visible child must still draw: {txt_hid}"
    );
    let img_count = tree_hid
        .pages
        .iter()
        .flat_map(|p| &p.items)
        .filter(|ti| matches!(ti.item, DrawItem::RasterImage { .. }))
        .count();
    assert_eq!(
        img_count, 0,
        "hidden image must not emit DrawItem::RasterImage"
    );
}

#[test]
fn aspect_ratio_sizes_replaced_blocks_and_taffy_items() {
    let fonts = load_fonts();
    let html = format!(
        r#"<!doctype html><html><head><style>
          @page {{ size: A4; margin: 40pt; }}
          img.ar {{ display: block; width: 160pt; aspect-ratio: 16 / 9; }}
          div.box {{ width: 160pt; aspect-ratio: 2 / 1; background-color: #ddeeff; }}
          div.flex {{ display: flex; gap: 10pt; }}
          div.item {{ width: 100pt; aspect-ratio: 4 / 1; background-color: #eeffdd; }}
        </style></head><body>
          <img class="ar" src="{TINY_PNG_DATA_URI}" alt="ar">
          <div class="box"></div>
          <div class="flex"><div class="item"></div></div>
        </body></html>"#
    );

    let doc = prepare_document(&html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");

    let img_rect = tree.pages[0]
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::RasterImage { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("image rect");
    assert!(
        (img_rect.w - 160.0).abs() < 1.0 && (img_rect.h - 90.0).abs() < 1.0,
        "expected 160x90 image for aspect-ratio 16/9, got {}x{}",
        img_rect.w,
        img_rect.h
    );

    let rects: Vec<_> = tree.pages[0]
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::Rect { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    assert!(
        rects
            .iter()
            .any(|r| (r.w - 160.0).abs() < 1.0 && (r.h - 80.0).abs() < 1.0),
        "expected 160x80 block div rect for aspect-ratio 2/1, got {rects:?}"
    );
    assert!(
        rects
            .iter()
            .any(|r| (r.w - 100.0).abs() < 1.0 && (r.h - 25.0).abs() < 1.5),
        "expected 100x25 flex item rect for aspect-ratio 4/1, got {rects:?}"
    );
}

#[test]
fn footnote_display_inline_and_compact_pack_horizontally() {
    let fonts = load_fonts();
    let make_html = |mode: &str, extra_long: bool| {
        let long_note = if extra_long {
            r#"<span class="fn">This is a deliberately very long compact footnote that must wrap onto multiple lines and therefore fall back cleanly to occupying its own full-width row beneath the shorter inline entries.</span>"#
        } else {
            ""
        };
        format!(
            r#"<!doctype html><html><head><style>
              @page {{ size: A4; margin: 40pt; }}
              .fn {{ float: footnote; footnote-display: {mode}; }}
            </style></head><body>
              <p>A<span class="fn">One</span> B<span class="fn">Two</span> C<span class="fn">Three</span>{long_note}</p>
            </body></html>"#
        )
    };

    let tree_block = paginate_document(&prepare_document(&make_html("block", false), &[]), &fonts)
        .expect("block");
    let tree_inline =
        paginate_document(&prepare_document(&make_html("inline", false), &[]), &fonts)
            .expect("inline");
    let tree_compact =
        paginate_document(&prepare_document(&make_html("compact", true), &[]), &fonts)
            .expect("compact");

    let fn_runs = |tree: &sorane_typeset::layout::FragmentTree, needle: &str| {
        all_text_runs(tree)
            .into_iter()
            .find(|r| matches!(r.3, SemanticTag::Footnote) && r.0.contains(needle))
            .unwrap_or_else(|| panic!("missing footnote run {needle:?}"))
    };

    let b1 = fn_runs(&tree_block, "One");
    let b2 = fn_runs(&tree_block, "Two");
    assert!(
        b2.2 > b1.2 + 5.0,
        "block footnotes should stack vertically: b1={b1:?}, b2={b2:?}"
    );

    let i1 = fn_runs(&tree_inline, "One");
    let i2 = fn_runs(&tree_inline, "Two");
    let i3 = fn_runs(&tree_inline, "Three");
    assert!(
        (i1.2 - i2.2).abs() < 0.5 && (i2.2 - i3.2).abs() < 0.5,
        "inline footnotes should share baseline_y: {i1:?}, {i2:?}, {i3:?}"
    );
    assert!(
        i1.1 < i2.1 && i2.1 < i3.1,
        "inline footnotes should advance horizontally: {i1:?}, {i2:?}, {i3:?}"
    );
    assert!(
        i1.2 > b1.2 + 5.0,
        "inline footnote row should occupy less height (start lower) than 3 stacked block footnotes"
    );

    let c1 = fn_runs(&tree_compact, "One");
    let c2 = fn_runs(&tree_compact, "Two");
    let cl = fn_runs(&tree_compact, "deliberately");
    assert!(
        (c1.2 - c2.2).abs() < 0.5 && c1.1 < c2.1,
        "short compact footnotes should share a row: {c1:?}, {c2:?}"
    );
    assert!(
        cl.2 > c1.2 + 5.0,
        "multi-line compact footnote should fall back to its own row: c1={c1:?}, cl={cl:?}"
    );
}
