// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration and rasterized visual regression tests for commercial cover & book typography:
//! - Full-bleed `@page` `background-color` + native PDF `LinearGradient` (arbitrary angles & stops)
//! - Multi-layer CSS `background-image` (`linear-gradient(...), url(...)`) + `inline_local_images_in_css`
//! - True `object-fit: cover` + `object-position` + `border-radius` clipping (`ClipPush`/`ClipPop`)
//! - Full-height covers (`100vh`/`100%`), `position: absolute` inset sizing, `z-index`, and `opacity`
//! - Mixed CJK/Latin `text-align: justify` without ASCII-space river gaps
//! - Heading `keep-with-next` lookahead over tables and chained headings

use std::{fs, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::{PdfOptions, PdfStandard, render_pdf},
    prepare_document,
    webpub::{inline_local_images_in_css, resolve_css_imports_from_file},
};

fn load_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let dejavu = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
        .expect("DejaVuSans.ttf installed");
    bundle.add_font(FontRole::Regular, dejavu, 0).unwrap();
    for jp in [
        "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ] {
        if let Ok(bytes) = fs::read(jp) {
            let _ = bundle.add_font(FontRole::Regular, bytes, 0);
            break;
        }
    }
    bundle
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(chunk_type);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_two_tone_png(w: u32, h: u32, left_rgb: [u8; 3], right_rgb: [u8; 3]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((h as usize) * (1 + (w as usize) * 3));
    for _y in 0..h {
        raw.push(0); // filter type None
        for x in 0..w {
            let rgb = if x < w / 2 { left_rgb } else { right_rgb };
            raw.extend_from_slice(&rgb);
        }
    }
    // Wrap raw scanlines in valid uncompressed zlib stored blocks (max 65535 bytes/block).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65535);
        let is_final = offset + len >= raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = len as u16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn rasterize_page(pdf_bytes: Vec<u8>, page_idx: usize) -> (u16, u16, Vec<[u8; 4]>) {
    let pdf = Pdf::new(Arc::new(pdf_bytes)).expect("hayro should parse PDF");
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let pixmap = render(
        &pages[page_idx],
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: 1.0,
            y_scale: 1.0,
            bg_color: WHITE,
        },
    );
    let w = pixmap.width();
    let h = pixmap.height();
    let rgba: Vec<[u8; 4]> = pixmap.data().iter().map(|p| [p.r, p.g, p.b, p.a]).collect();
    (w, h, rgba)
}

fn pixel_at(w: u16, rgba: &[[u8; 4]], x: usize, y: usize) -> [u8; 4] {
    rgba[y * usize::from(w) + x]
}

#[test]
fn page_full_bleed_background_color_and_native_linear_gradient() {
    let fonts = load_fonts();
    let css = r#"
        @page {
            size: 148mm 210mm;
            margin: 0;
            bleed: 3mm;
            background-color: #0b192c;
            background-image: linear-gradient(135deg, #0d47a1 0%, #1565c0 55%, #0a192f 100%);
        }
        body { margin: 0; padding: 24pt; color: #ffffff; }
        h1 { font-size: 24pt; color: #ffffff; }
    "#;
    let html = r#"<!doctype html><html lang="en"><body><h1>Cover Title</h1></body></html>"#;

    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &fonts).expect("paginate cover");
    assert_eq!(tree.pages.len(), 1);

    let page = &tree.pages[0];
    let bleed = page.bleed_pt;
    assert!((bleed - 3.0 * 72.0 / 25.4).abs() < 0.2);

    let grads: Vec<_> = page
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::LinearGradient {
                rect,
                x1,
                y1,
                x2,
                y2,
                stops,
                ..
            } => Some((rect, *x1, *y1, *x2, *y2, stops)),
            _ => None,
        })
        .collect();
    assert_eq!(
        grads.len(),
        1,
        "expected a single native LinearGradient item (not 24 rect strips)"
    );
    let (rect, x1, y1, x2, y2, stops) = grads[0];
    assert!(
        (rect.x + bleed).abs() < 0.2,
        "gradient must extend into left bleed"
    );
    assert!(
        (rect.y + bleed).abs() < 0.2,
        "gradient must extend into top bleed"
    );
    assert!(
        (rect.w - (page.size.width_pt + 2.0 * bleed)).abs() < 0.5,
        "gradient width must span trim + 2*bleed"
    );
    assert!(
        (x2 - x1).abs() > 10.0 && (y2 - y1).abs() > 10.0,
        "135deg gradient must have diagonal vector, got ({x1},{y1})->({x2},{y2})"
    );
    assert_eq!(stops.len(), 3);
    assert!((stops[1].offset - 0.55).abs() < 0.01);

    // Must render cleanly in both default and PDF/UA-1 modes.
    let pdf_default = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let ua_opts = PdfOptions {
        tagged: true,
        standard: PdfStandard::PdfUa1,
        ..PdfOptions::default()
    };
    let pdf_ua = render_pdf(&tree, &fonts, &ua_opts).expect("PDF/UA-1 with native LinearGradient");
    assert!(pdf_ua.starts_with(b"%PDF-"));

    let (w, h, rgba) = rasterize_page(pdf_default, 0);
    let top_left = pixel_at(w, &rgba, 4, 4);
    let bot_right = pixel_at(w, &rgba, usize::from(w) - 5, usize::from(h) - 5);
    assert!(
        top_left[2] > 100 && top_left[0] < 60,
        "top-left bleed corner should be deep blue, got {top_left:?}"
    );
    assert!(
        bot_right[2] < top_left[2].saturating_sub(25),
        "bottom-right corner should darken along 135deg gradient: tl={top_left:?}, br={bot_right:?}"
    );
}

#[test]
fn multilayer_background_and_css_local_image_inlining() {
    let fonts = load_fonts();
    let tmp =
        std::env::temp_dir().join(format!("sorane_typeset_css_inline_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("assets")).unwrap();
    let red_png = make_two_tone_png(64, 64, [220, 20, 20], [220, 20, 20]);
    fs::write(tmp.join("assets/cover.png"), &red_png).unwrap();

    let raw_css = r#"
        @page {
            size: 120pt 120pt;
            margin: 0;
            background-image: linear-gradient(180deg, rgba(0, 0, 255, 0.5), rgba(0, 0, 255, 0.5)), url("assets/cover.png");
            background-size: cover;
        }
        /* url("assets/cover.png") inside comment must not be touched */
        .escape { background-image: url("../outside.png"); }
        body { margin: 0; }
    "#;
    let css_path = tmp.join("cover.css");
    fs::write(&css_path, raw_css).unwrap();

    let inlined = inline_local_images_in_css(raw_css, &tmp, &tmp);
    assert!(
        inlined.contains("data:image/png;base64,"),
        "local CSS url() image should be inlined"
    );
    assert!(
        inlined.contains(r#"url("../outside.png")"#),
        "escaping traversal URL must NOT be inlined"
    );
    assert!(
        inlined.contains(r#"/* url("assets/cover.png") inside comment"#),
        "CSS comment must stay untouched"
    );

    let resolved_css = resolve_css_imports_from_file(&css_path, &tmp).unwrap();
    let html = r#"<!doctype html><html lang="en"><body><p> </p></body></html>"#;
    let doc = prepare_document(html, &[&resolved_css]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let items = &tree.pages[0].items;
    let raster_pos = items
        .iter()
        .position(|i| matches!(i.item, DrawItem::RasterImage { .. }))
        .expect("bottom layer RasterImage present");
    let grad_pos = items
        .iter()
        .position(|i| matches!(i.item, DrawItem::LinearGradient { .. }))
        .expect("top overlay LinearGradient present");
    assert!(
        raster_pos < grad_pos,
        "CSS background layers must paint back-to-front (image before gradient overlay)"
    );

    let pdf_bytes = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let (w, h, rgba) = rasterize_page(pdf_bytes, 0);
    let mid = pixel_at(w, &rgba, usize::from(w) / 2, usize::from(h) / 2);
    assert!(
        mid[0] > 70 && mid[2] > 90 && mid[1] < 40,
        "50% blue overlay over red PNG should blend to purple, got {mid:?}"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn object_fit_cover_and_border_radius_clipping_on_images() {
    let fonts = load_fonts();
    // Wide 200x40 PNG: left half bright red, right half bright green.
    let wide_png = make_two_tone_png(200, 40, [230, 20, 20], [20, 210, 20]);
    let data_uri = format!(
        "data:image/png;base64,{}",
        BASE64_STANDARD.encode(&wide_png)
    );

    let css = r#"
        @page { size: 300pt 300pt; margin: 20pt; }
        body { margin: 0; }
        img.cover-card {
            display: block;
            width: 100pt;
            height: 100pt;
            margin: 0;
            object-fit: cover;
            object-position: left center;
            border-radius: 22pt;
        }
        img.tall-hero {
            display: block;
            width: 100pt;
            height: 220pt;
            margin: 0;
            object-fit: cover;
        }
    "#;
    let html = format!(
        r#"<!doctype html><html lang="en"><body><img class="cover-card" src="{data_uri}" alt="Cover Card" /><div style="break-before: page;"><img class="tall-hero" src="{data_uri}" alt="Tall Hero" /></div></body></html>"#
    );

    let doc = prepare_document(&html, &[css]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    assert_eq!(tree.pages.len(), 2);

    // Page 1: ClipPush(100x100, r=22) -> RasterImage(500x100 anchored at left) -> ClipPop.
    let p1 = &tree.pages[0].items;
    let clip_push = p1
        .iter()
        .find_map(|i| match &i.item {
            DrawItem::ClipPush { rect, radius_pt } => Some((*rect, *radius_pt)),
            _ => None,
        })
        .expect("ClipPush emitted for object-fit: cover + border-radius");
    assert!((clip_push.0.w - 100.0).abs() < 0.5);
    assert!((clip_push.0.h - 100.0).abs() < 0.5);
    assert!((clip_push.1 - 22.0).abs() < 0.5);

    let img_rect = p1
        .iter()
        .find_map(|i| match &i.item {
            DrawItem::RasterImage { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("RasterImage present");
    assert!(
        (img_rect.w - 500.0).abs() < 1.0 && (img_rect.h - 100.0).abs() < 1.0,
        "5:1 image covering 100x100 frame should scale to 500x100 without distortion, got {img_rect:?}"
    );
    assert!(
        (img_rect.x - clip_push.0.x).abs() < 0.5,
        "object-position: left center should align image left edge with frame left edge"
    );
    assert!(
        p1.iter().any(|i| matches!(i.item, DrawItem::ClipPop)),
        "matching ClipPop must be emitted"
    );

    // Page 2: explicit height: 220pt (> 60% of 260pt content height) must NOT be capped to 60%!
    let p2_clip = tree.pages[1]
        .items
        .iter()
        .find_map(|i| match &i.item {
            DrawItem::ClipPush { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("page 2 cover ClipPush");
    assert!(
        p2_clip.h > 210.0,
        "explicit height: 220pt image should not be artificially capped at 60%, got {}",
        p2_clip.h
    );

    // Must pass PDF/UA-1 validation cleanly (ClipPush/ClipPop outside BDC/EMC!).
    let ua_opts = PdfOptions {
        tagged: true,
        standard: PdfStandard::PdfUa1,
        ..PdfOptions::default()
    };
    let pdf_ua = render_pdf(&tree, &fonts, &ua_opts).expect("PDF/UA-1 with clipped Figure");

    let (w, _h, rgba) = rasterize_page(pdf_ua, 0);
    let fx = clip_push.0.x.round() as usize;
    let fy = clip_push.0.y.round() as usize;
    let corner_px = pixel_at(w, &rgba, fx + 1, fy + 1);
    let center_px = pixel_at(w, &rgba, fx + 50, fy + 50);
    let outside_right_px = pixel_at(w, &rgba, fx + 120, fy + 50);
    assert!(
        corner_px[0] > 240 && corner_px[1] > 240 && corner_px[2] > 240,
        "rounded corner outside 22pt radius must be clipped to white, got {corner_px:?}"
    );
    assert!(
        center_px[0] > 180 && center_px[1] < 60,
        "left-aligned cover crop center must be red, got {center_px:?}"
    );
    assert!(
        outside_right_px[0] > 240 && outside_right_px[1] > 240 && outside_right_px[2] > 240,
        "unclipped overflow outside 100pt frame must be clipped to white, got {outside_right_px:?}"
    );
}

#[test]
fn full_height_cover_absolute_insets_z_index_and_opacity() {
    let fonts = load_fonts();
    let css = r#"
        @page { size: 400pt 600pt; margin: 0; }
        body { margin: 0; }
        .cover {
            min-height: 100vh;
            background-color: #102a43;
            color: #ffffff;
            padding: 36pt;
        }
        .bg-accent {
            position: absolute;
            top: 0;
            right: 0;
            bottom: 0;
            left: 0;
            background-color: #334e68;
            z-index: -1;
        }
        .footer-band {
            position: absolute;
            left: 30pt;
            right: 30pt;
            bottom: 40pt;
            padding: 12pt;
            background-color: #f59e0b;
            opacity: 0.5;
            color: #111111;
        }
    "#;
    let html = r#"<!doctype html><html lang="en"><body>
        <div class="cover">
            <h1>Full-Height Cover</h1>
            <div class="bg-accent"></div>
            <div class="footer-band"><p>Publisher Imprint</p></div>
        </div>
    </body></html>"#;

    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    assert_eq!(tree.pages.len(), 1);
    let items = &tree.pages[0].items;

    // 1. Negative z-index element must appear BEFORE foreground heading TextRun.
    let bg_accent_idx = items
        .iter()
        .position(|ti| matches!(ti.item, DrawItem::Rect { rect, .. } if (rect.w - 400.0).abs() < 1.0 && (rect.h - 600.0).abs() < 1.0))
        .expect("inset: 0 bg-accent full-page rect");
    let heading_idx = items
        .iter()
        .position(
            |ti| matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Full-Height")),
        )
        .expect("heading text run");
    assert!(
        bg_accent_idx < heading_idx,
        "z-index: -1 layer ({bg_accent_idx}) must be painted behind foreground heading ({heading_idx})"
    );

    // 2. Footer band with left: 30pt; right: 30pt; bottom: 40pt; opacity: 0.5 must have width == 340pt and alpha ~128.
    let footer_rect = items
        .iter()
        .find_map(|ti| match &ti.item {
            DrawItem::Rect {
                rect,
                fill: Some(fill),
                ..
            } if (rect.w - 340.0).abs() < 1.0 && rect.y > 450.0 => Some((*rect, fill.alpha())),
            _ => None,
        })
        .expect("inset-sized footer band rect (w=340pt near bottom)");
    assert!(
        (footer_rect.0.x - 30.0).abs() < 0.5,
        "footer band x should be 30pt, got {}",
        footer_rect.0.x
    );
    assert!(
        (footer_rect.1 as i32 - 128).abs() <= 2,
        "opacity: 0.5 should scale alpha to ~128, got {}",
        footer_rect.1
    );
}

#[test]
fn mixed_cjk_latin_justify_prevents_river_gaps() {
    let fonts = load_fonts();
    let css = r#"
        @page { size: 280pt 400pt; margin: 20pt; }
        body { margin: 0; font-size: 10pt; line-height: 1.6; text-align: justify; }
    "#;
    let html = r#"<!doctype html><html lang="ja"><body>
        <p>現代の日本語文字コード実装ではUnicode規格のUAX #29書記素クラスタ定義を参照しながら文字列長や部分文字列切り出しを正確に処理することが求められます。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let mut checked_space = false;
    for ti in &tree.pages[0].items {
        if let DrawItem::TextRun {
            text,
            glyphs,
            font_size_pt,
            ..
        } = &ti.item
            && text.contains('#')
            && text.contains(' ')
        {
            for g in glyphs {
                let ch = text
                    .get(g.cluster as usize..)
                    .and_then(|s| s.chars().next());
                if ch == Some(' ') {
                    checked_space = true;
                    assert!(
                        g.x_advance_pt <= font_size_pt * 0.75,
                        "ASCII space in mixed CJK/Latin justified line must not stretch into a river: advance={}pt (fs={}pt) in {:?}",
                        g.x_advance_pt,
                        font_size_pt,
                        text
                    );
                }
            }
        }
    }
    assert!(
        checked_space,
        "expected to find justified line containing 'UAX #29'"
    );
}

#[test]
fn heading_keep_with_next_lookahead_prevents_orphan_before_table_and_chained_headings() {
    let fonts = load_fonts();
    // Content height = 300 - 40 = 260pt. Filler takes ~195pt, leaving ~65pt — enough for h2 (20pt)
    // plus old hardcoded 28pt (48pt < 65pt), NOT enough for h2 + table (20 + 76 = 96pt > 65pt)!
    let css = r#"
        @page { size: 320pt 300pt; margin: 20pt; }
        body { margin: 0; font-size: 10pt; line-height: 1.5; }
        .spacer { height: 195pt; background-color: #f8fafc; }
        h2 { font-size: 13pt; margin: 6pt 0 4pt 0; }
        h3 { font-size: 11pt; margin: 4pt 0 4pt 0; }
        table { width: 100%; border-collapse: collapse; }
        th, td { border: 0.5pt solid #cbd5e1; padding: 6pt; }
    "#;
    let html_table = r#"<!doctype html><html lang="ja"><body>
        <div class="spacer"><p>Intro filler</p></div>
        <h2>Table Heading</h2>
        <table>
            <thead><tr><th>Col A</th><th>Col B</th></tr></thead>
            <tbody>
                <tr><td>Row 1A</td><td>Row 1B</td></tr>
                <tr><td>Row 2A</td><td>Row 2B</td></tr>
                <tr><td>Row 3A</td><td>Row 3B</td></tr>
            </tbody>
        </table>
    </body></html>"#;

    let doc = prepare_document(html_table, &[css]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    assert!(tree.pages.len() >= 2, "table should flow to page 2");

    let heading_page = tree
        .pages
        .iter()
        .position(|p| {
            p.items.iter().any(|ti| {
                matches!(ti.tag, SemanticTag::Heading(2))
                    && matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Table Heading"))
            })
        })
        .expect("heading placed");
    let first_table_page = tree
        .pages
        .iter()
        .position(|p| {
            p.items
                .iter()
                .any(|ti| matches!(ti.tag, SemanticTag::StructuredTableCell(_)))
        })
        .expect("table placed");
    assert_eq!(
        heading_page, first_table_page,
        "heading before table must stay on the same page as the table (heading page={heading_page}, table page={first_table_page})"
    );

    // Chained headings h2 + h3 + paragraph must stay together on the same page.
    let html_chain = r#"<!doctype html><html lang="ja"><body>
        <div class="spacer"><p>Intro filler</p></div>
        <h2>Parent Heading</h2>
        <h3>Child Heading</h3>
        <p>First body paragraph line one and line two following chained headings.</p>
    </body></html>"#;
    let doc2 = prepare_document(html_chain, &[css]);
    let tree2 = paginate_document(&doc2, &fonts).unwrap();
    let h2_page = tree2
        .pages
        .iter()
        .position(|p| {
            p.items.iter().any(|ti| {
                matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Parent Heading"))
            })
        })
        .unwrap();
    let h3_page = tree2
        .pages
        .iter()
        .position(|p| {
            p.items.iter().any(|ti| {
                matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("Child Heading"))
            })
        })
        .unwrap();
    let body_page = tree2
        .pages
        .iter()
        .position(|p| {
            p.items.iter().any(|ti| {
                matches!(&ti.item, DrawItem::TextRun { text, .. } if text.contains("First body paragraph"))
            })
        })
        .unwrap();
    assert_eq!(h2_page, h3_page, "chained h2 and h3 must stay on same page");
    assert_eq!(
        h3_page, body_page,
        "chained h2+h3 must stay on same page as following paragraph"
    );
}
