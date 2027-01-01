// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 9 integration tests:
//! - Multi-page split container chrome (`.callout`, `<pre>`, `box-decoration-break: clone`)
//! - Multi-page `vertical-rl` `<blockquote>` background + right-edge accent bar continuity
//! - Block, image, and table `width` / `max-width` / `margin: auto` horizontal centering
//! - Exact snapshot-and-retry `break-inside: avoid` push-down for cards and `<figure>` blocks

use std::{fs, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::PaintColor,
    layout::DrawItem,
    pdf::PdfOptions,
    render_html_to_pdf,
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
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed reading font {path}: {e}"));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

fn count_non_white_pixels(pixmap: &hayro::vello_cpu::Pixmap) -> usize {
    pixmap
        .data()
        .iter()
        .filter(|px| px.r < 250 || px.g < 250 || px.b < 250)
        .count()
}

fn rasterize_all_pages(pdf_bytes: &[u8]) {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: 1.0,
        y_scale: 1.0,
        bg_color: WHITE,
    };
    for (idx, page) in pdf.pages().iter().enumerate() {
        let pm = render(page, &cache, &interp, &rs, &ps);
        assert!(
            count_non_white_pixels(&pm) > 200,
            "page {} should contain visible rendered content",
            idx + 1
        );
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn make_solid_rgb_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut png = Vec::from([137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut png, b"IHDR", &ihdr);

    let row_len = 1 + (width as usize) * 3;
    let mut raw = Vec::with_capacity(row_len * height as usize);
    let mut row = Vec::with_capacity(row_len);
    row.push(0);
    for _ in 0..width {
        row.extend_from_slice(&rgb);
    }
    for _ in 0..height {
        raw.extend_from_slice(&row);
    }
    let mut zlib = Vec::with_capacity(raw.len() + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_last = u8::from(offset + chunk_len == raw.len());
        zlib.push(is_last);
        zlib.extend_from_slice(&(chunk_len as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk_len as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

#[test]
fn multipage_chrome_and_pre_preserve_decorations_on_every_page() {
    let fonts = load_test_fonts();
    let callout_paras: String = (1..=12)
        .map(|i| {
            format!("<p>CALLOUT_LINE_{i}: Long styled block content flowing across pages.</p>")
        })
        .collect();
    let pre_lines: String = (1..=26)
        .map(|i| format!("CODE_LINE_{i:02}: let val_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n");

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<style>
@page {{ size: 360pt 260pt; margin: 24pt; }}
body {{ font-size: 9.5pt; margin: 0; }}
.callout {{
  background-color: #eff6ff;
  border-left: 4pt solid #1d4ed8;
  border-radius: 6pt;
  padding: 10pt;
  box-decoration-break: clone;
}}
pre {{
  background-color: #f1f5f9;
  border: 1pt solid #94a3b8;
  border-radius: 4pt;
  padding: 8pt;
  box-decoration-break: clone;
}}
</style>
</head>
<body>
  <div class="callout">{callout_paras}</div>
  <pre><code>{pre_lines}</code></pre>
</body>
</html>"#
    );

    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let callout_pages: Vec<usize> = tree
        .pages
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.items.iter().any(|ti| {
                matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("CALLOUT_LINE_"))
            })
        })
        .map(|(i, _)| i)
        .collect();
    assert!(
        callout_pages.len() >= 2,
        "expected .callout to span >= 2 pages, got {callout_pages:?}"
    );

    for p_idx in &callout_pages {
        let items = &tree.pages[*p_idx].items;
        let has_bg = items.iter().any(|ti| {
            matches!(
                &ti.item,
                DrawItem::RoundedRect {
                    fill: Some(fill),
                    radius_pt,
                    ..
                } if *fill == PaintColor::rgb(0xef, 0xf6, 0xff) && (*radius_pt - 6.0).abs() < 0.2
            )
        });
        let has_bar = items.iter().any(|ti| {
            matches!(
                &ti.item,
                DrawItem::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    color,
                    width_pt,
                } if *color == PaintColor::rgb(0x1d, 0x4e, 0xd8)
                    && (x1 - x2).abs() < 0.1
                    && (y2 - y1) > 10.0
                    && (*width_pt - 4.0).abs() < 0.5
            )
        });
        assert!(
            has_bg && has_bar,
            "page {} of split .callout missing cloned bg={has_bg} or bar={has_bar}",
            p_idx + 1
        );
    }

    let code_pages: Vec<usize> = tree
        .pages
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.items.iter().any(|ti| {
                matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("CODE_LINE_"))
            })
        })
        .map(|(i, _)| i)
        .collect();
    assert!(
        code_pages.len() >= 2,
        "expected <pre> to span >= 2 pages, got {code_pages:?}"
    );
    for p_idx in &code_pages {
        let items = &tree.pages[*p_idx].items;
        let has_pre_bg = items.iter().any(|ti| {
            matches!(
                &ti.item,
                DrawItem::RoundedRect {
                    fill: Some(fill),
                    ..
                } if *fill == PaintColor::rgb(0xf1, 0xf5, 0xf9)
            )
        });
        assert!(
            has_pre_bg,
            "page {} of split <pre> missing background rect",
            p_idx + 1
        );
    }

    rasterize_all_pages(&pdf);
}

#[test]
fn vertical_rl_multipage_blockquote_preserves_right_accent_bar() {
    let fonts = load_test_fonts();
    let long_quote = "縦書きの長い引用文が複数のページにまたがる場合でも、背景矩形と右端のアクセント線が各ページに欠落なく描画されることを確認するための十分な長さの日本語文章です。さらに文章を追加して二ページ目以降へ確実に分割します。".repeat(3);
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="ja">
<head>
<style>
@page {{ size: 240pt 260pt; margin: 24pt; }}
html, body {{
  writing-mode: vertical-rl;
  font-size: 11pt;
  margin: 0;
}}
blockquote {{
  background-color: #eff6ff;
  border-inline-start-color: #1d4ed8;
}}
</style>
</head>
<body>
  <blockquote><p>{long_quote}</p></blockquote>
</body>
</html>"#
    );

    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(
        tree.pages.len() >= 2,
        "expected vertical blockquote to span >= 2 pages, got {}",
        tree.pages.len()
    );

    for (idx, page) in tree.pages.iter().enumerate() {
        let has_bg = page.items.iter().any(|ti| {
            matches!(
                &ti.item,
                DrawItem::Rect { fill: Some(fill), .. }
                    | DrawItem::RoundedRect { fill: Some(fill), .. }
                    if *fill == PaintColor::rgb(0xef, 0xf6, 0xff)
            )
        });
        let has_bar = page.items.iter().any(|ti| {
            matches!(
                &ti.item,
                DrawItem::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    color,
                    ..
                } if *color == PaintColor::rgb(0x1d, 0x4e, 0xd8)
                    && (x1 - x2).abs() < 0.1
                    && (y2 - y1) > 20.0
            )
        });
        assert!(
            has_bg && has_bar,
            "vertical page {} missing quote bg={has_bg} or right accent bar={has_bar}",
            idx + 1
        );
    }

    rasterize_all_pages(&pdf);
}

#[test]
fn block_image_and_table_width_max_width_and_margin_auto_centering() {
    let fonts = load_test_fonts();
    let png_b64 = BASE64_STANDARD.encode(make_solid_rgb_png(200, 100, [37, 99, 235]));
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<style>
@page {{ size: A4; margin: 40pt; }}
body {{ font-size: 10pt; margin: 0; }}
.narrow {{
  max-width: 240pt;
  margin: 0 auto 12pt auto;
  padding: 10pt;
  background-color: #f8fafc;
  border: 1pt solid #94a3b8;
}}
img.centered {{
  width: 140pt;
  margin: 8pt auto;
}}
table.centered {{
  width: 260pt;
  margin: 8pt auto;
}}
</style>
</head>
<body>
  <div class="narrow">
    <p>CENTERED_CARD text that wraps inside the constrained 240pt card width.</p>
  </div>
  <img class="centered" src="data:image/png;base64,{png_b64}" alt="aspect test">
  <table class="centered">
    <thead><tr><th>Col A</th><th>Col B</th></tr></thead>
    <tbody><tr><td>Cell 1</td><td>Cell 2</td></tr></tbody>
  </table>
</body>
</html>"#
    );

    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let page = &tree.pages[0];
    let page_center_x = page.size.width_pt * 0.5;

    let card_rect = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::Rect {
                rect,
                fill: Some(fill),
                ..
            } if *fill == PaintColor::rgb(0xf8, 0xfa, 0xfc) => Some(*rect),
            _ => None,
        })
        .expect("expected centered .narrow card rect");
    assert!(
        (card_rect.w - 240.0).abs() < 1.5,
        "expected card width ~= 240pt, got {}",
        card_rect.w
    );
    assert!(
        ((card_rect.x + card_rect.w * 0.5) - page_center_x).abs() < 1.5,
        "expected card centered around {page_center_x}, got {}",
        card_rect.x + card_rect.w * 0.5
    );

    // Ensure child text wraps cleanly inside the card right padding.
    for ti in &page.items {
        if let DrawItem::TextRun {
            x,
            advance_pt,
            text,
            ..
        } = &ti.item
            && text.contains("CENTERED_CARD")
        {
            assert!(
                x + advance_pt <= card_rect.x + card_rect.w - 4.0,
                "card text overflowed right edge ({} > {})",
                x + advance_pt,
                card_rect.x + card_rect.w
            );
        }
    }

    let img_rect = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::RasterImage { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("expected centered RasterImage");
    assert!(
        (img_rect.w - 140.0).abs() < 1.5 && (img_rect.h - 70.0).abs() < 1.5,
        "expected 2:1 image sized to 140x70pt, got {}x{}",
        img_rect.w,
        img_rect.h
    );
    assert!(
        ((img_rect.x + img_rect.w * 0.5) - page_center_x).abs() < 1.5,
        "expected image centered around {page_center_x}, got {}",
        img_rect.x + img_rect.w * 0.5
    );

    // Collect table cell border rects (header/body cells).
    let mut tbl_min_x = f32::INFINITY;
    let mut tbl_max_x = f32::NEG_INFINITY;
    for ti in &page.items {
        if let DrawItem::Rect {
            rect,
            stroke: Some(_),
            ..
        } = &ti.item
            && rect.y > img_rect.y + img_rect.h
        {
            tbl_min_x = tbl_min_x.min(rect.x);
            tbl_max_x = tbl_max_x.max(rect.x + rect.w);
        }
    }
    let tbl_w = tbl_max_x - tbl_min_x;
    let tbl_center = (tbl_min_x + tbl_max_x) * 0.5;
    assert!(
        (tbl_w - 260.0).abs() < 2.0,
        "expected table width ~= 260pt, got {tbl_w}"
    );
    assert!(
        (tbl_center - page_center_x).abs() < 2.0,
        "expected table centered around {page_center_x}, got {tbl_center}"
    );

    rasterize_all_pages(&pdf);
}

#[test]
fn heading_moves_with_fitting_block_without_replaying_counters_or_anchors() {
    let fonts = load_test_fonts();
    let filler = "<p>Filler</p>".repeat(8);
    let rows: Vec<_> = (0..10).map(|n| format!("ROW{n:02}")).collect();
    let cells: String = rows
        .iter()
        .map(|s| format!("<tr><td>{s}</td></tr>"))
        .collect();
    let code = format!("<pre>{}</pre>", rows.join("\n"));
    for body in [
        format!("<table><thead><tr><th>Header</th></tr></thead>{cells}</table>"),
        format!("<figure><figcaption>Sample</figcaption>{code}</figure>"),
        code,
    ] {
        let render = |rule: &str| {
            let html = format!(
                r#"<!doctype html><style>
                @page {{ size:320pt 300pt; margin:20pt }}
                body {{ margin:0; font-size:10pt; line-height:1.5; counter-reset:part }}
                p {{ margin:0 }}
                h2 {{ font-size:13pt; margin:0 0 4pt; break-after:avoid; counter-increment:part; {rule} }}
                h2::before {{ content:counter(part) ". " }}
                pre,figure,table {{ break-inside:avoid; margin:0 }}
                table {{ width:100%; border-collapse:collapse }}
                th,td {{ padding:1pt; border:0.5pt solid #333 }}
                </style>{filler}<h2 id="target">Title</h2>
                {body}<p id="end">End</p>"#
            );
            let doc = sorane_typeset::prepare_document(&html, &[]);
            sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap()
        };
        let tree = render("");
        assert_eq!(tree.anchors["target"].page_index, 1, "{body}");
        assert_eq!(tree.outlines.len(), 1);
        assert_eq!(tree.outlines[0].page_index, 1);
        assert!(
            tree.pages[1].items.iter().any(|t| matches!(&t.item,
                DrawItem::TextRun { text, .. } if text.contains("ROW09")
            )),
            "{body}"
        );
        assert!(
            tree == render("break-before:page"),
            "a discarded pass left state behind: {body}"
        );
    }
}

#[test]
fn nearly_full_page_code_shares_its_first_fragment_with_the_heading() {
    let fonts = load_test_fonts();
    let rows: Vec<_> = (0..15).map(|n| format!("CODE{n:02}")).collect();
    let code = format!(
        "<figure><figcaption>Sample</figcaption><pre>{}</pre></figure>",
        rows.join("\n")
    );
    let render = |prefix: &str, rule: &str| {
        let html = format!(
            r#"<!doctype html><style>
            @page {{ size:320pt 300pt; margin:20pt }}
            body {{ margin:0; font-size:10pt; line-height:15pt }}
            h2 {{ font-size:14pt; margin:0 0 15pt; break-after:avoid }}
            pre,figure {{ break-inside:avoid; margin:0; line-height:15pt }}
            figure {{ {rule} }}
            </style>{prefix}{code}"#
        );
        let doc = sorane_typeset::prepare_document(&html, &[]);
        sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap()
    };
    let title = "<h2>Title</h2>";
    assert_eq!(render("", "").pages.len(), 1);
    let tree = render(title, "");
    assert_eq!(tree.pages.len(), 2);
    let text = |page: usize| -> String {
        tree.pages[page]
            .items
            .iter()
            .filter_map(|t| match &t.item {
                DrawItem::TextRun { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    };
    assert!(text(0).contains("CODE00"));
    assert!(text(1).contains("CODE14"));
    let all = text(0) + &text(1);
    for row in rows {
        assert_eq!(all.matches(&row).count(), 1);
    }
    let forced = render(title, "break-before:page");
    assert_eq!(forced.pages.len(), 2);
    assert!(forced.pages[1].items.iter().any(|t| matches!(&t.item,
        DrawItem::TextRun { text, .. } if text.contains("CODE00")
    )));
}

#[test]
fn full_page_table_keeps_header_and_first_row_with_heading() {
    let fonts = load_test_fonts();
    let cells: String = (0..15)
        .map(|n| format!("<tr><td>ROW{n:02}</td></tr>"))
        .collect();
    let render = |prefix: &str| {
        let html = format!(
            r#"<!doctype html><style>
            @page {{ size:320pt 300pt; margin:20pt }}
            body {{ margin:0; font-size:10pt; line-height:1.5 }}
            h2 {{ margin:0 0 24pt; font-size:14pt; break-after:avoid }}
            table {{ width:100%; border-collapse:collapse; break-inside:avoid }}
            th,td {{ padding:1pt; border:0.5pt solid #333 }}
            </style>{prefix}<table id="table"><thead><tr><th>Header</th></tr></thead>
            <tbody>{cells}</tbody></table>"#
        );
        let doc = sorane_typeset::prepare_document(&html, &[]);
        sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap()
    };
    assert_eq!(render("").pages.len(), 1);
    let tree = render("<h2>Title</h2>");
    assert_eq!(tree.pages.len(), 2);
    assert_eq!(tree.anchors["table"].page_index, 0);
    for (i, row) in ["ROW00", "ROW14"].iter().enumerate() {
        for label in ["Header", *row] {
            assert!(
                tree.pages[i].items.iter().any(|t| matches!(&t.item,
                    DrawItem::TextRun { text, .. } if text.contains(label)
                )),
                "missing {label} on page {}",
                i + 1
            );
        }
    }
}

#[test]
fn heading_keep_sees_subheading_inside_a_section() {
    let fonts = load_test_fonts();
    let filler = "<p>Filler</p>".repeat(12);
    let html = format!(
        r#"<!doctype html><style>
        @page {{ size:320pt 300pt; margin:20pt }}
        body {{ margin:0; font-size:10pt; line-height:15pt }}
        p {{ margin:0 }}
        h2,h3 {{ margin:10pt 0 5pt; font-size:14pt; break-after:avoid }}
        </style>{filler}<h2 id="outer">Outer</h2>
        <section>
        <h3 id="inner">Inner</h3><p id="intro">Intro</p></section>"#
    );
    let doc = sorane_typeset::prepare_document(&html, &[]);
    let tree = sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap();
    for id in ["outer", "inner", "intro"] {
        assert_eq!(tree.anchors[id].page_index, 1, "{id}");
    }
}

#[test]
fn oversized_avoid_blocks_use_the_space_below_the_heading() {
    let fonts = load_test_fonts();
    let rows: Vec<_> = (0..34).map(|i| format!("ROW{i:02}")).collect();
    let cells: String = rows
        .iter()
        .map(|s| format!("<tr><td>{s}</td></tr>"))
        .collect();
    let paragraphs: String = rows
        .iter()
        .map(|s| format!("<p id='{s}'>{s}</p>"))
        .collect();
    let pre = format!("<pre>{}</pre>", rows.join("\n"));
    let table =
        format!("<table><thead><tr><th>Header</th></tr></thead><tbody>{cells}</tbody></table>");
    for (name, body) in [
        ("table", table),
        ("figure", format!("<figure>{pre}</figure>")),
        ("code", pre),
        ("container", format!("<div>{paragraphs}</div>")),
    ] {
        let render = |rule: &str| {
            let html = format!(
                r#"<!doctype html><style>
                @page {{ size:320pt 300pt; margin:20pt }}
                body {{ margin:0; font-size:10pt; line-height:1.5 }}
                h2 {{ font-size:13pt; margin:0 0 4pt; break-after:avoid }}
                table,figure,pre,div {{ break-inside:{rule}; margin:0 }}
                table {{ width:100%; border-collapse:collapse }}
                th,td {{ border:0.5pt solid #333; padding:2pt }}
                p {{ margin:0; counter-increment:para }}
                p::before {{ content:counter(para) ". " }}
                </style><h2 id="title">Heading</h2>{body}"#
            );
            let doc = sorane_typeset::prepare_document(&html, &[]);
            sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap()
        };
        let tree = render("avoid");
        assert!(tree.pages.len() >= 2, "{name} must span multiple pages");
        assert!(
            tree.pages[0].items.iter().any(|t| matches!(&t.item,
                DrawItem::TextRun { text, .. } if text.contains("ROW00")
            )),
            "{name} stranded the heading on its own page"
        );
        let reference = render("auto");
        assert_eq!(tree.pages.len(), reference.pages.len(), "{name}");
        assert_eq!(tree.anchors, reference.anchors, "{name}");
        assert!(
            tree == reference,
            "{name} left a trace of a discarded layout"
        );
    }
}

#[test]
fn oversized_parent_preserves_nested_keeps_forced_breaks_and_targets() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html><style>
        @page { size:320pt 300pt; margin:20pt }
        body { margin:0; font-size:10pt; line-height:1.5 }
        p { margin:0 } div { break-inside:avoid }
        </style>
        <h1>Start</h1>
        <div>
          <section><p id="intro">Intro</p><p>one</p><p>two</p><p>three</p>
            <p>four</p><p>five</p><p>six</p></section>
          <div><p id="a">CardStart</p><p>CardTwo</p><p>CardThree</p>
            <p>CardFour</p><p>CardFive</p><p id="b">CardEnd</p></div>
          <h2 id="forced" style="break-before:page">Forced</h2><p>BodyEnd</p>
        </div>"#;
    let doc = sorane_typeset::prepare_document(html, &[]);
    let tree = sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap();
    assert_eq!(tree.pages.len(), 3);
    assert_eq!(tree.anchors["intro"].page_index, 0);
    assert_eq!(tree.anchors["a"].page_index, 1);
    assert_eq!(tree.anchors["b"].page_index, 1);
    assert_eq!(tree.anchors["forced"].page_index, 2);
    assert_eq!(tree.outlines.len(), 2);
    assert_eq!(tree.outlines[1].page_index, 2);
}

#[test]
fn break_inside_avoid_pushes_whole_card_and_figure_to_next_page() {
    let fonts = load_test_fonts();
    let png_b64 = BASE64_STANDARD.encode(make_solid_rgb_png(240, 120, [16, 185, 129]));
    let filler: String = (1..=8)
        .map(|i| format!("<p>FILLER_{i}: Occupying top portion of page one.</p>"))
        .collect();
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<style>
@page {{ size: 360pt 280pt; margin: 24pt; }}
body {{ font-size: 9.5pt; margin: 0; }}
p {{ margin: 0 0 8pt 0; }}
.card {{
  break-inside: avoid;
  background-color: #fef3c7;
  border: 1pt solid #d97706;
  border-radius: 6pt;
  padding: 10pt;
  margin: 0 0 12pt 0;
}}
figure {{
  break-inside: avoid;
  margin: 12pt 0 0 0;
}}
</style>
</head>
<body>
  {filler}
  <div class="card">
    <p><strong>KEEP_CARD_HEAD</strong></p>
    <p>KEEP_CARD_BODY_1: First line inside unbreakable card.</p>
    <p>KEEP_CARD_BODY_2: Second line inside unbreakable card.</p>
    <p>KEEP_CARD_BODY_3: Third line inside unbreakable card.</p>
  </div>
  <figure>
    <img src="data:image/png;base64,{png_b64}" alt="keep figure">
    <figcaption>KEEP_FIG_CAPTION</figcaption>
  </figure>
</body>
</html>"#
    );

    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    let find_pages = |needle: &str| -> Vec<usize> {
        tree.pages
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.items.iter().any(|ti| {
                    matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains(needle))
                })
            })
            .map(|(i, _)| i)
            .collect()
    };

    let head_pages = find_pages("KEEP_CARD_HEAD");
    let body3_pages = find_pages("KEEP_CARD_BODY_3");
    assert_eq!(head_pages.len(), 1);
    assert_eq!(body3_pages.len(), 1);
    assert_eq!(
        head_pages[0], body3_pages[0],
        "entire break-inside: avoid card must stay together on one page"
    );
    assert!(
        head_pages[0] >= 1,
        "expected card pushed cleanly onto page 2+, got page {}",
        head_pages[0] + 1
    );

    // Ensure no card background rect was left behind on page 1.
    let card_bg_on_p0 = tree.pages[0].items.iter().any(|ti| {
        matches!(
            &ti.item,
            DrawItem::RoundedRect { fill: Some(fill), .. }
                if *fill == PaintColor::rgb(0xfe, 0xf3, 0xc7)
        )
    });
    assert!(
        !card_bg_on_p0,
        "snapshot-and-retry must discard abandoned card rect on page 1"
    );

    let fig_img_pages: Vec<usize> = tree
        .pages
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.items
                .iter()
                .any(|ti| matches!(&ti.item, DrawItem::RasterImage { .. }))
        })
        .map(|(i, _)| i)
        .collect();
    let fig_cap_pages = find_pages("KEEP_FIG_CAPTION");
    assert_eq!(fig_img_pages.len(), 1);
    assert_eq!(fig_cap_pages.len(), 1);
    assert_eq!(
        fig_img_pages[0], fig_cap_pages[0],
        "figure image and figcaption must stay together on the same page"
    );

    rasterize_all_pages(&pdf);
}

#[test]
fn tall_grid_container_paginates_by_row_across_pages() {
    let fonts = load_test_fonts();
    let mut cards = String::new();
    for i in 1..=16 {
        cards.push_str(&format!(
            r#"<div class="sorane-card"><h3>GRID_CARD_{i:02}</h3><p>Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.</p></div>"#
        ));
    }
    let html = format!(
        r#"<!DOCTYPE html>
<html>
<head>
<style>
@page {{ size: A5; margin: 36pt; }}
.grid {{
  display: grid;
  grid-template-columns: repeat(2, 1fr);
  gap: 12pt;
}}
.sorane-card {{
  border: 1pt solid #cbd5e1;
  border-radius: 4pt;
  padding: 8pt;
  background-color: #f8fafc;
}}
</style>
</head>
<body>
  <div class="grid">{cards}</div>
</body>
</html>"#
    );

    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(
        tree.pages.len() >= 2,
        "expected 16-card 2-column grid on A5 to paginate across >= 2 pages, got {}",
        tree.pages.len()
    );

    // Every card must appear and stay within the page content box (no bottom overflow).
    for i in 1..=16 {
        let needle = format!("GRID_CARD_{i:02}");
        let mut found = false;
        for p in &tree.pages {
            for ti in &p.items {
                if let DrawItem::TextRun {
                    text, baseline_y, ..
                } = &ti.item
                    && text.contains(&needle)
                {
                    found = true;
                    assert!(
                        *baseline_y <= p.size.height_pt - 36.0 + 1.0,
                        "card {needle} overflowed bottom margin: baseline_y={baseline_y} on page height {}",
                        p.size.height_pt
                    );
                }
            }
        }
        assert!(found, "missing card {needle}");
    }

    rasterize_all_pages(&pdf);
}
