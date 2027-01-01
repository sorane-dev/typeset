// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 21 integration tests (Book Readiness):
//! - Local relative image inlining (PNG/JPEG/WebP/SVG) with containment & symlink rejection
//! - Mermaid SVG `<foreignObject>` HTML label fallback (incl. Japanese & multi-line)
//! - Full-bleed cover Flexbox layout (`height`, nested flex, `object-fit: contain`, heading font-size)
//! - `columns` shorthand & `white-space: nowrap` (inline + table column width)
//! - `float: footnote` on `::before` / `::after` pseudo-elements (external link URL footnotes)
//! - `@page` `var()` resolution, `calc()` multiply/divide, `min()`/`max()`, recursive `@import`
//! - Hierarchical PDF `/Outlines` tree matching heading levels
//! - WebPub `pageBreakBefore: "recto"`, `data-chapter-title`, single-quote & percent-encoded hrefs

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    css::{
        MarginBoxType, parse_stylesheet,
        values::{ContentItem, ContentValue, eval_calc_pt, eval_math_length_pt},
    },
    font::{FontBundle, FontRole},
    layout::{DrawItem, PageFragment, paginate_document},
    pdf::{PdfOptions, render_pdf},
    prepare_document, render_html_to_pdf,
    webpub::{
        combine_webpub_chapters, inline_local_images_in_html, parse_webpub_manifest,
        render_webpub_directory_to_pdf, resolve_css_imports_from_file,
    },
};

fn load_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let candidates: &[(FontRole, &[(&str, u32)])] = &[
        (
            FontRole::Regular,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
                ("/System/Library/Fonts/Helvetica.ttc", 0),
            ],
        ),
        (
            FontRole::Bold,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
                ("/System/Library/Fonts/Helvetica.ttc", 1),
            ],
        ),
        (
            FontRole::Mono,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
                ("/System/Library/Fonts/Menlo.ttc", 0),
            ],
        ),
        (
            FontRole::CjkFallback,
            &[
                ("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf", 0),
                ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
            ],
        ),
    ];
    for (role, paths) in candidates {
        for (path, idx) in *paths {
            let p = Path::new(path);
            if p.is_file()
                && let Ok(bytes) = fs::read(p)
                && bundle.add_font(*role, bytes, *idx).is_ok()
            {
                break;
            }
        }
    }
    assert!(
        !bundle.is_empty(),
        "test environment must provide system fonts"
    );
    bundle
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sorane-typeset-phase21-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn page_all_text(page: &PageFragment) -> String {
    page.items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn count_non_white_pixels(pdf_bytes: &[u8], page_idx: usize) -> usize {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: 1.5,
        y_scale: 1.5,
        bg_color: WHITE,
    };
    let pm = render(&pdf.pages()[page_idx], &cache, &interp, &rs, &ps);
    pm.data()
        .iter()
        .filter(|px| px.r < 250 || px.g < 250 || px.b < 250)
        .count()
}

fn count_dark_pixels(pdf_bytes: &[u8], page_idx: usize) -> usize {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: 1.5,
        y_scale: 1.5,
        bg_color: WHITE,
    };
    let pm = render(&pdf.pages()[page_idx], &cache, &interp, &rs, &ps);
    pm.data()
        .iter()
        .filter(|px| px.r < 100 && px.g < 100 && px.b < 100)
        .count()
}

// 1x1 red PNG
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn local_image_inlining_handles_relative_assets_and_blocks_escapes() {
    let base = temp_dir("local-img");
    let pub_dir = base.join("book");
    let figs = pub_dir.join("figures");
    fs::create_dir_all(&figs).unwrap();
    fs::write(figs.join("dot.png"), PNG_1X1).unwrap();
    fs::write(
        figs.join("box.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#2563eb"/></svg>"##,
    )
    .unwrap();
    let secret = base.join("secret.png");
    fs::write(&secret, PNG_1X1).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&secret, figs.join("escape.png")).unwrap();

    let canon = fs::canonicalize(&pub_dir).unwrap();
    let html = r#"<html><body>
        <img src="figures/dot.png?v=1" alt="dot">
        <img class="fig" src='figures/box.svg' alt="box">
        <img src="../secret.png" alt="parent-escape">
        <img src="figures/escape.png" alt="symlink-escape">
        <img data-src="figures/dot.png" src="https://example.com/x.png" alt="external">
    </body></html>"#;

    let inlined = inline_local_images_in_html(html, &pub_dir, &canon);
    assert!(
        inlined.contains("data:image/png;base64,"),
        "PNG should be inlined"
    );
    assert!(
        inlined.contains("data:image/svg+xml;base64,"),
        "SVG should be inlined"
    );
    assert!(
        inlined.contains(r#"src="../secret.png""#),
        "parent traversal must be blocked"
    );
    #[cfg(unix)]
    assert!(
        inlined.contains(r#"src="figures/escape.png""#),
        "symlink escape must be blocked"
    );
    assert!(
        inlined.contains(r#"data-src="figures/dot.png""#),
        "data-src attribute must not be rewritten"
    );
    assert!(
        inlined.contains(r#"src="https://example.com/x.png""#),
        "external URL must remain untouched"
    );

    let fonts = load_fonts();
    let (tree, pdf) = render_html_to_pdf(&inlined, &[], &fonts, &PdfOptions::default()).unwrap();
    let has_raster = tree.pages[0]
        .items
        .iter()
        .any(|ti| matches!(ti.item, DrawItem::RasterImage { .. }));
    let has_svg = tree.pages[0]
        .items
        .iter()
        .any(|ti| matches!(ti.item, DrawItem::Svg { .. }));
    assert!(
        has_raster,
        "inlined PNG should produce DrawItem::RasterImage"
    );
    assert!(has_svg, "inlined SVG should produce DrawItem::Svg");
    assert!(count_non_white_pixels(&pdf, 0) > 100);

    let _ = fs::remove_dir_all(&base);
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn mermaid_svg_foreign_object_renders_visible_text_labels() {
    let fonts = load_fonts();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120" width="240" height="120">
        <rect x="20" y="20" width="200" height="80" fill="#f8fafc" stroke="#334155" stroke-width="2"/>
        <g transform="translate(60, 40)">
            <foreignObject width="120" height="40">
                <div xmlns="http://www.w3.org/1999/xhtml" style="color: #0f172a; text-align: center;">
                    <span class="nodeLabel"><p>ユーザー<br/>Auth &amp; Token</p></span>
                </div>
            </foreignObject>
        </g>
        <g transform="translate(0, 0)">
            <foreignObject width="0" height="0">
                <div xmlns="http://www.w3.org/1999/xhtml"><span class="edgeLabel"></span></div>
            </foreignObject>
        </g>
    </svg>"##;
    let html = format!(r#"<!doctype html><html lang="ja"><body>{svg}</body></html>"#);
    let (tree, pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(
        tree.pages[0]
            .items
            .iter()
            .any(|ti| matches!(ti.item, DrawItem::Svg { .. }))
    );
    let dark_fo = count_dark_pixels(&pdf, 0);
    // Border + filled rect alone would have far fewer dark text pixels; compare against empty label SVG.
    let svg_no_fo = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120" width="240" height="120">
        <rect x="20" y="20" width="200" height="80" fill="#f8fafc" stroke="#334155" stroke-width="2"/>
    </svg>"##;
    let html_no_fo = format!(r#"<!doctype html><html lang="ja"><body>{svg_no_fo}</body></html>"#);
    let (_, pdf_no_fo) =
        render_html_to_pdf(&html_no_fo, &[], &fonts, &PdfOptions::default()).unwrap();
    let dark_no_fo = count_dark_pixels(&pdf_no_fo, 0);
    assert!(
        dark_fo > dark_no_fo + 100,
        "foreignObject text label should draw additional dark text pixels (with_fo={dark_fo}, without_fo={dark_no_fo})"
    );
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn cover_flexbox_respects_height_nested_flex_object_fit_and_heading_size() {
    let fonts = load_fonts();
    let svg_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="200" height="100" fill="#0f766e"/></svg>"##,
    );
    let html = format!(
        r##"<!doctype html>
        <html lang="ja">
        <head><style>
            @page cover {{ size: A5; margin: 0; }}
            .cover {{
                page: cover;
                width: 148mm;
                height: 210mm;
                display: flex;
                flex-direction: column;
                background: #ffffff;
            }}
            .cover-title-area {{ padding: 17mm 7mm 4mm 7mm; }}
            .cover-title {{ font-size: 28pt; font-weight: 700; margin: 0; }}
            .cover-animal {{
                flex: 1 1 auto;
                display: flex;
                align-items: center;
                justify-content: center;
                min-height: 0;
                padding: 2mm 6mm;
            }}
            .cover-animal-img {{
                max-width: 92%;
                max-height: 100%;
                object-fit: contain;
            }}
            .cover-footer {{
                padding: 0mm 7mm 10mm 7mm;
                display: flex;
                justify-content: flex-end;
                align-items: center;
            }}
            .cover-author {{ font-size: 16pt; margin: 0; }}
        </style></head>
        <body>
            <div class="cover">
                <div class="cover-title-area">
                    <h1 class="cover-title">Digital Credentials</h1>
                </div>
                <div class="cover-animal">
                    <img src="data:image/svg+xml;base64,{svg_b64}" class="cover-animal-img" alt="cover">
                </div>
                <div class="cover-footer">
                    <p class="cover-author">Author Name</p>
                </div>
            </div>
        </body></html>"##
    );

    let (tree, _pdf) = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(tree.pages.len(), 1, "cover should stay on a single A5 page");
    let page = &tree.pages[0];
    let page_h = page.size.height_pt;
    let page_w = page.size.width_pt;

    let title_run = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text,
                font_size_pt,
                baseline_y,
                ..
            } if text.contains("Digital") => Some((*font_size_pt, *baseline_y)),
            _ => None,
        })
        .expect("cover title text run");
    assert!(
        (title_run.0 - 28.0).abs() < 0.5,
        "cover h1 should render at 28pt, got {}",
        title_run.0
    );
    assert!(title_run.1 < page_h * 0.25, "title should be near the top");

    let author_run = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text,
                x,
                baseline_y,
                ..
            } if text.contains("Author") => Some((*x, *baseline_y)),
            _ => None,
        })
        .expect("cover author text run");
    assert!(
        author_run.1 > page_h * 0.80,
        "footer author should sit near bottom of A5 page (y={}, page_h={page_h})",
        author_run.1
    );
    assert!(
        author_run.0 > page_w * 0.50,
        "footer author should be right-aligned via justify-content: flex-end (x={}, page_w={page_w})",
        author_run.0
    );

    let img_rect = page
        .items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::Svg { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("cover illustration SVG");
    assert!(
        img_rect.y > title_run.1 && img_rect.y + img_rect.h < author_run.1,
        "cover image ({img_rect:?}) must sit between title ({}) and footer ({})",
        title_run.1,
        author_run.1
    );
    let ratio = img_rect.w / img_rect.h;
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "object-fit: contain should preserve 2:1 aspect ratio, got {ratio}"
    );
}

#[test]
fn columns_shorthand_and_whitespace_nowrap_work() {
    let fonts = load_fonts();
    let html = r#"<!doctype html><html lang="en">
    <head><style>
        @page { size: A5; margin: 15mm; }
        .index-list { list-style: none; padding: 0; columns: 2; column-gap: 6mm; }
        .index-list li { font-size: 9pt; }
        .narrow { width: 60pt; }
        .nobr { white-space: nowrap; }
        table { width: 280pt; border-collapse: collapse; }
        td:first-child { white-space: nowrap; }
    </style></head>
    <body>
        <ul class="index-list">
            <li>Alpha</li><li>Beta</li><li>Gamma</li><li>Delta</li>
            <li>Epsilon</li><li>Zeta</li><li>Eta</li><li>Theta</li>
        </ul>
        <div class="narrow"><p><span class="nobr">UnbreakableLongToken</span></p></div>
        <table>
            <tr><td>VeryLongNoWrapLabel</td><td>This description cell wraps naturally across multiple lines inside the table.</td></tr>
        </table>
    </body></html>"#;

    let (tree, _pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let page = &tree.pages[0];

    let xs: Vec<f32> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { text, x, .. }
                if matches!(text.trim(), "Alpha" | "Epsilon" | "Theta") =>
            {
                Some(*x)
            }
            _ => None,
        })
        .collect();
    assert!(
        xs.len() >= 2
            && xs.iter().max_by(|a, b| a.total_cmp(b)).unwrap()
                - xs.iter().min_by(|a, b| a.total_cmp(b)).unwrap()
                > 100.0,
        "columns: 2 shorthand should place items in two distinct columns, got xs={xs:?}"
    );

    let nobr_runs: Vec<(&str, f32)> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text, baseline_y, ..
            } if text.contains("UnbreakableLongToken") => Some((text.as_str(), *baseline_y)),
            _ => None,
        })
        .collect();
    assert_eq!(
        nobr_runs.len(),
        1,
        "white-space: nowrap must keep token on a single run/line: {nobr_runs:?}"
    );

    let td_runs: Vec<(&str, f32)> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text, baseline_y, ..
            } if text.contains("VeryLongNoWrapLabel") => Some((text.as_str(), *baseline_y)),
            _ => None,
        })
        .collect();
    assert_eq!(
        td_runs.len(),
        1,
        "table cell with white-space: nowrap must not wrap: {td_runs:?}"
    );
}

#[test]
fn pseudo_element_float_footnote_renders_external_link_footnotes() {
    let fonts = load_fonts();
    let html = r#"<!doctype html><html lang="en">
    <head><style>
        @page { size: A5; margin: 15mm; }
        a[href^="http"]::before {
            content: counter(vs-counter-footnote) ". " attr(href);
            float: footnote;
            font-size: 8pt;
        }
        a[href^="http"]::after {
            content: "[ref]";
            font-size: 7pt;
        }
    </style></head>
    <body>
        <p>Read the <a href="https://example.org/spec">specification</a> and <a href="https://example.net/guide">guide</a>.</p>
    </body></html>"#;

    let (tree, _pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let text = page_all_text(&tree.pages[0]);
    assert!(
        text.contains("https://example.org/spec"),
        "expected first URL footnote in page text: {text}"
    );
    assert!(
        text.contains("https://example.net/guide"),
        "expected second URL footnote in page text: {text}"
    );
    assert!(
        text.contains("1. https://example.org/spec"),
        "expected single counter prefix '1. ' without duplication: {text}"
    );
    assert!(
        !text.contains("1. 1. "),
        "counter must not be duplicated in pseudo-element footnote: {text}"
    );
}

#[test]
fn css_calc_min_max_page_vars_and_recursive_imports() {
    assert!((eval_calc_pt("calc(1.5 * 1rem)", 10.0, 12.0).unwrap() - 18.0).abs() < 0.01);
    assert!((eval_calc_pt("calc(24pt / 2 + 4pt)", 10.0, 12.0).unwrap() - 16.0).abs() < 0.01);
    assert!(eval_calc_pt("calc(10pt / 0)", 10.0, 12.0).is_none());
    assert!((eval_math_length_pt("min(2ch, 5vw)", 10.0, 12.0).unwrap() - 10.0).abs() < 0.01);
    assert!(
        (eval_math_length_pt("max(10pt, 1rem, 20pt)", 10.0, 12.0).unwrap() - 20.0).abs() < 0.01
    );

    let html = r##"<!doctype html><html><head><style>
        :root {
            --page-size: A5;
            --hdr: "Book Title";
            --margin-top: 20mm;
        }
        @page {
            size: var(--page-size);
            margin-top: var(--margin-top);
            @top-left { content: var(--hdr); }
        }
        @page cover {
            --hdr: none;
            margin: 0;
        }
        .cover { page: cover; }
    </style></head><body><div class="cover">Cover</div><p style="break-before: page;">Body</p></body></html>"##;

    let doc = prepare_document(html, &[]);
    let cover_master = doc.page_masters.resolve(Some("cover"), 1, false, false);
    assert!((cover_master.size.width_pt - 148.0 * 72.0 / 25.4).abs() < 0.5);
    assert!((cover_master.margin_pt.top).abs() < 0.01);
    assert_eq!(
        cover_master.margin_boxes[&MarginBoxType::TopLeft].content,
        ContentValue::None
    );

    let body_master = doc.page_masters.resolve(None, 2, false, false);
    assert!((body_master.margin_pt.top - 20.0 * 72.0 / 25.4).abs() < 0.5);
    assert_eq!(
        body_master.margin_boxes[&MarginBoxType::TopLeft].content,
        ContentValue::Items(vec![ContentItem::Text("Book Title".to_owned())])
    );

    // Recursive @import + cycle protection + override order
    let dir = temp_dir("css-import");
    fs::write(
        dir.join("base.css"),
        r##"@import "./main.css"; p { color: #111111; }"##,
    )
    .unwrap();
    fs::write(
        dir.join("main.css"),
        r##"@import url("base.css"); p { color: #222222; }"##,
    )
    .unwrap();
    let canon = fs::canonicalize(&dir).unwrap();
    let resolved = resolve_css_imports_from_file(&dir.join("main.css"), &canon).unwrap();
    let base_pos = resolved.find("#111111").expect("imported base rule");
    let main_pos = resolved.find("#222222").expect("parent main rule");
    assert!(base_pos < main_pos, "imported CSS must precede parent CSS");
    assert!(
        parse_stylesheet(r#"@import url("sub.css") print; @import "screen.css" screen;"#).imports
            == vec!["sub.css".to_owned()],
        "only print-matching @import should be extracted"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pdf_outlines_are_hierarchical() {
    let fonts = load_fonts();
    let html = r#"<!doctype html><html lang="en"><body>
        <h1>Part One</h1>
        <h2>Section 1.1</h2>
        <h3>Detail 1.1.1</h3>
        <h2>Section 1.2</h2>
        <h1>Part Two</h1>
        <h2>Section 2.1</h2>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let pdf = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let raw = String::from_utf8_lossy(&pdf);

    // In PDF Outlines, the root /Outlines dict has /Count equal to visible items.
    // Because H1 is open (contains open=false H2 children), visible count under root should be:
    // Part One (1) + Section 1.1 (1, closed so Detail 1.1.1 hidden) + Section 1.2 (1)
    // + Part Two (1) + Section 2.1 (1) = 5 (NOT 6 flat items).
    assert!(raw.contains("/Outlines"), "PDF must have /Outlines");
    assert!(
        raw.contains("/Count 5"),
        "hierarchical outline should have root visible /Count 5 (H3 under closed H2)"
    );
    // And a closed intermediate H2 node with 1 child (Detail 1.1.1) emits /Count -1.
    assert!(
        raw.contains("/Count -1"),
        "closed H2 parent with one H3 child should emit /Count -1"
    );
}

#[test]
fn webpub_enhancements_recto_title_and_percent_encoded_href() {
    let manifest_json = r#"{
        "name": "Sample Book",
        "inLanguage": "ja",
        "readingOrder": [
            { "url": "cover.html", "name": "Cover", "pageBreakBefore": "recto" },
            { "url": "toc.html", "pageBreakBefore": "page" },
            { "url": "index.html", "name": "Index" }
        ],
        "resources": [
            { "url": "style.css" }
        ]
    }"#;
    let manifest = parse_webpub_manifest(manifest_json).unwrap();
    let chapters = vec![
        (
            "cover.html".to_owned(),
            "<html><head><title>表紙</title></head><body><p>Cover</p></body></html>".to_owned(),
        ),
        (
            "toc.html".to_owned(),
            r#"<html><body><a href='index.html#%E7%B4%A2%E5%BC%95'>索引へ</a></body></html>"#
                .to_owned(),
        ),
        (
            "index.html".to_owned(),
            r#"<html><head><title>索引ページ</title></head><body><h1 id="索引">索引</h1></body></html>"#
                .to_owned(),
        ),
    ];

    let (combined, _) = combine_webpub_chapters(&manifest, &chapters, &[]);
    assert!(combined.contains(r#"data-chapter-title="表紙""#));
    assert!(combined.contains(r#"data-chapter-title="索引ページ""#));
    assert!(combined.contains(r#"style="break-before: right;""#));
    assert!(combined.contains("href='#索引'"));

    let dir = temp_dir("webpub-full");
    fs::create_dir_all(dir.join("figures")).unwrap();
    fs::write(dir.join("figures/dot.png"), PNG_1X1).unwrap();
    fs::write(dir.join("publication.json"), manifest_json).unwrap();
    fs::write(dir.join("theme.css"), "@page { size: A5; margin: 15mm; }").unwrap();
    fs::write(
        dir.join("style.css"),
        "@import './theme.css'; a::after { content: ' p.' target-counter(attr(href), page); }",
    )
    .unwrap();
    fs::write(
        dir.join("cover.html"),
        r#"<html><head><title>表紙</title></head><body><h1>Cover</h1><img src="figures/dot.png" alt="dot"></body></html>"#,
    )
    .unwrap();
    fs::write(
        dir.join("toc.html"),
        r#"<html><body><a href='index.html#%E7%B4%A2%E5%BC%95'>索引へ</a></body></html>"#,
    )
    .unwrap();
    fs::write(
        dir.join("index.html"),
        r#"<html><body><h1 id="索引">索引</h1><p>Body</p></body></html>"#,
    )
    .unwrap();

    let fonts = load_fonts();
    let (tree_a, pdf_a) =
        render_webpub_directory_to_pdf(&dir, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf_b) =
        render_webpub_directory_to_pdf(&dir, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf_a, pdf_b, "WebPub PDF output must be byte-identical");
    assert!(
        tree_a.anchors.contains_key("索引"),
        "expected decoded Japanese anchor '索引'"
    );
    let toc_text = page_all_text(&tree_a.pages[1]);
    assert!(
        toc_text.contains("p.3"),
        "TOC link should resolve to page 3 via target-counter: {toc_text}"
    );
    let _ = fs::remove_dir_all(&dir);
}
