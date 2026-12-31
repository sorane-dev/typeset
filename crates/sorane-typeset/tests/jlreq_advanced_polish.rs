// SPDX-License-Identifier: MIT OR Apache-2.0

//! Comprehensive integration tests for the remaining W3C JLREQ & Japanese typesetting polish
//! (Batches A–D):
//!
//! - **Batch A**: Styled 傍線 (`text-decoration-style: solid|double|dotted|dashed|wavy`,
//!   `text-decoration-color`, `text-underline-position: under|left|right`) and 圏点 extensions
//!   (`text-emphasis-position`, `text-emphasis-color`, JLREQ §3.3.9 punctuation suppression,
//!   ruby + emphasis opposite-side collision avoidance).
//! - **Batch B**: Vertical multi-column `column-span: all` (with clipped horizontal `column-rule`),
//!   `column-fill: balance`, and gyodori page/column-start trim (`-sorane-gyodori-trim: auto`,
//!   `margin-trim: block-start`, JLREQ §4.1.4/§4.1.6).
//! - **Batch C**: Horizontal & vertical warichu line-end splitting (§3.4.2) and automatic brackets
//!   (`-sorane-warichu-brackets: auto`, §3.4.3), `ruby-overhang: none|auto` (§3.3.3),
//!   `ruby-merge: separate|collapse|auto` (§3.3.5), and vertical 合印 (`aijirushi`, §4.2.5)
//!   upright right-shoulder TCY footnote calls.
//! - **Batch D**: Extended JLREQ Appendix A classes (`cl-09`..`cl-26`) & `line-break: strict|normal|loose`,
//!   paragraph final-line orphan-char prevention (`-sorane-widow-chars: 2..=6`), OpenType
//!   `BASE`/`OS/2` vertical sideways Latin central baseline precision (§3.2.1), and Kanbun Kundoku
//!   (漢文訓点: 返り点・送り仮名・竪点 + Unicode `U+3190..=U+319F`).

use sorane_typeset::{
    font::{FontBundle, FontId, FontRole},
    inline::ColorRgba,
    ja::{
        JlreqDetailedClass, classify_jlreq_detailed, is_inseparable_pair, is_jlreq_emphasis_exempt,
        is_kinsoku_no_start,
    },
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::PdfOptions,
    prepare_document, render_html_to_pdf,
    style::{HangingPunctuation, LineBreak, TextOrientation},
    vertical::{
        KanbunMarkKind, VerticalInlineItem, VerticalLayoutOptions, VerticalTextPolicy,
        layout_vertical_items_with_policy,
    },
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
fn batch_a_horizontal_and_vertical_bousen_styles_positions_and_colors() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 140mm 160mm; margin: 15mm; }
        body { font-size: 12pt; line-height: 1.8; }
        .solid { text-decoration: underline solid #112233; text-underline-position: under; }
        .dbl { text-decoration: underline double #cc0000; }
        .dot { text-decoration: underline dotted #006600; }
        .dash { text-decoration: underline dashed #0000cc; }
        .wavy { text-decoration: underline wavy #990099; }
    </style></head><body>
        <p><span class="solid">実線</span> <span class="dbl">二重線</span> <span class="dot">点線</span> <span class="dash">破線</span> <span class="wavy">波線</span></p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let page = &tree.pages[0];

    let mut line_count = 0usize;
    let mut path_count = 0usize;
    let mut has_red_stroke = false;
    let mut has_purple_path = false;
    for ti in &page.items {
        match &ti.item {
            DrawItem::Line { color, .. } => {
                line_count += 1;
                let rgb = color.to_rgba_fallback();
                if rgb.r == 0xcc && rgb.g == 0 && rgb.b == 0 {
                    has_red_stroke = true;
                }
            }
            DrawItem::Path { stroke, .. } => {
                path_count += 1;
                if let Some((s, _)) = stroke {
                    let rgb = s.to_rgba_fallback();
                    if rgb.r == 0x99 && rgb.g == 0 && rgb.b == 0x99 {
                        has_purple_path = true;
                    }
                }
            }
            _ => {}
        }
    }
    assert!(
        line_count >= 5,
        "solid + double + dotted + dashed must emit multiple stroke lines (got {line_count})"
    );
    assert!(
        path_count >= 1 && has_purple_path,
        "wavy decoration must emit a colored Path (paths={path_count}, purple={has_purple_path})"
    );
    assert!(
        has_red_stroke,
        "text-decoration-color #cc0000 must propagate to stroke paint"
    );

    // Vertical left vs right 傍線 positioning (JLREQ §3.3.10)
    let v_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 120mm 120mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 12pt; line-height: 2.0; }
        .vleft { text-decoration: underline solid #aa2200; text-underline-position: left; }
        .vright { text-decoration: underline double #0044aa; text-underline-position: right; }
    </style></head><body>
        <p><span class="vleft">左傍線</span>と<span class="vright">右傍線</span></p>
    </body></html>"#;
    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).unwrap();
    let v_page = &v_tree.pages[0];

    let mut left_xs = Vec::new();
    let mut right_xs = Vec::new();
    for ti in &v_page.items {
        if let DrawItem::Line { x1, color, .. } = &ti.item {
            let rgb = color.to_rgba_fallback();
            if rgb.r == 0xaa && rgb.g == 0x22 && rgb.b == 0 {
                left_xs.push(*x1);
            } else if rgb.r == 0 && rgb.g == 0x44 && rgb.b == 0xaa {
                right_xs.push(*x1);
            }
        }
    }
    assert_eq!(left_xs.len(), 1, "solid left 傍線 emits 1 vertical line");
    assert_eq!(
        right_xs.len(),
        2,
        "double right 傍線 emits 2 parallel vertical lines"
    );
    assert!(
        left_xs[0] < right_xs[0] - 8.0,
        "left 傍線 (x={}) must sit to the left of right 傍線 (x={})",
        left_xs[0],
        right_xs[0]
    );

    // Verify clean deterministic PDF rendering.
    let pdf1 = render_html_to_pdf(v_html, &[], &fonts, &PdfOptions::default()).unwrap();
    let pdf2 = render_html_to_pdf(v_html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        pdf1, pdf2,
        "vertical styled 傍線 PDF must be byte-identical"
    );
}

#[test]
fn batch_a_emphasis_position_color_punctuation_suppression_and_ruby_collision() {
    assert!(is_jlreq_emphasis_exempt('、'));
    assert!(is_jlreq_emphasis_exempt('。'));
    assert!(is_jlreq_emphasis_exempt('「'));
    assert!(is_jlreq_emphasis_exempt('」'));
    assert!(is_jlreq_emphasis_exempt('！'));
    assert!(is_jlreq_emphasis_exempt('　'));
    assert!(!is_jlreq_emphasis_exempt('漢'));
    assert!(!is_jlreq_emphasis_exempt('あ'));

    let fonts = load_ja_fonts();
    // 1. Horizontal: `under` position + color + punctuation suppression + ruby opposite-side.
    let h_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 140mm 100mm; margin: 15mm; }
        body { font-size: 12pt; line-height: 2.0; }
        .em-under { text-emphasis: filled dot #cc1122; text-emphasis-position: under left; }
        .em-over { text-emphasis: filled dot #1144cc; text-emphasis-position: over right; }
    </style></head><body>
        <p><span class="em-under">「漢字、仮名。」</span></p>
        <p><span class="em-over"><ruby>東京<rt>とうきょう</rt></ruby></span></p>
    </body></html>"#;
    let h_doc = prepare_document(h_html, &[]);
    let h_tree = paginate_document(&h_doc, &fonts).unwrap();
    let h_page = &h_tree.pages[0];

    let mut base_y_under = None;
    let mut red_marks_y = Vec::new();
    let mut ruby_base_y = None;
    let mut ruby_rt_y = None;
    let mut blue_marks_y = Vec::new();
    for ti in &h_page.items {
        if let DrawItem::TextRun {
            baseline_y,
            font_size_pt,
            color,
            text,
            ..
        } = &ti.item
        {
            let rgb = color.to_rgba_fallback();
            if text.contains('漢') {
                base_y_under = Some(*baseline_y);
            } else if rgb.r == 0xcc && rgb.g == 0x11 && rgb.b == 0x22 && *font_size_pt < 8.0 {
                red_marks_y.push(*baseline_y);
            } else if text == "東京" && *font_size_pt >= 11.0 {
                ruby_base_y = Some(*baseline_y);
            } else if text.contains("とう") && *font_size_pt < 8.0 {
                ruby_rt_y = Some(*baseline_y);
            } else if rgb.r == 0x11 && rgb.g == 0x44 && rgb.b == 0xcc && *font_size_pt < 8.0 {
                blue_marks_y.push(*baseline_y);
            }
        }
    }
    assert_eq!(
        red_marks_y.len(),
        4,
        "JLREQ §3.3.9 must suppress emphasis on 「、。」 leaving exactly 4 marks for 漢字仮名, got {}",
        red_marks_y.len()
    );
    let by = base_y_under.expect("base text y missing");
    assert!(
        red_marks_y.iter().all(|&my| my > by),
        "text-emphasis-position: under marks ({red_marks_y:?}) must sit below base y={by}"
    );
    let rby = ruby_base_y.expect("ruby base y missing");
    let rty = ruby_rt_y.expect("ruby rt y missing");
    assert!(rty < rby, "over ruby must sit above base");
    assert!(
        !blue_marks_y.is_empty() && blue_marks_y.iter().all(|&my| my > rby),
        "emphasis marks on over-ruby must shift to opposite (under) side ({blue_marks_y:?} vs base y={rby})"
    );

    // 2. Vertical: left emphasis position + punctuation suppression + ruby opposite-side.
    let v_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 140mm 100mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 12pt; line-height: 2.2; }
        .em-left { text-emphasis: filled dot #cc1122; text-emphasis-position: under left; }
        .em-ruby { text-emphasis: filled dot #1144cc; text-emphasis-position: over right; }
    </style></head><body>
        <p><span class="em-left">「漢字、仮名。」</span></p>
        <p><span class="em-ruby"><ruby>東京<rt>とうきょう</rt></ruby></span></p>
    </body></html>"#;
    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).unwrap();
    let v_page = &v_tree.pages[0];

    let mut v_base_x = None;
    let mut v_left_marks_x = Vec::new();
    let mut v_ruby_base_x = None;
    let mut v_ruby_rt_x = None;
    let mut v_ruby_emph_x = Vec::new();
    for ti in &v_page.items {
        if let DrawItem::TextRun {
            x,
            font_size_pt,
            color,
            text,
            ..
        } = &ti.item
        {
            let rgb = color.to_rgba_fallback();
            if text.contains('漢') {
                v_base_x = Some(*x);
            } else if rgb.r == 0xcc && rgb.g == 0x11 && rgb.b == 0x22 && *font_size_pt < 8.0 {
                v_left_marks_x.push(*x);
            } else if text == "東京" && *font_size_pt >= 11.0 {
                v_ruby_base_x = Some(*x);
            } else if text.contains("とう") && *font_size_pt < 8.0 {
                v_ruby_rt_x = Some(*x);
            } else if rgb.r == 0x11 && rgb.g == 0x44 && rgb.b == 0xcc && *font_size_pt < 8.0 {
                v_ruby_emph_x.push(*x);
            }
        }
    }
    assert_eq!(
        v_left_marks_x.len(),
        4,
        "vertical JLREQ §3.3.9 must suppress emphasis on 「、。」 leaving 4 marks, got {}",
        v_left_marks_x.len()
    );
    let vbx = v_base_x.expect("vertical base x missing");
    assert!(
        v_left_marks_x.iter().all(|&mx| mx < vbx),
        "vertical left emphasis ({v_left_marks_x:?}) must sit to the left of base x={vbx}"
    );
    let vrbx = v_ruby_base_x.expect("vertical ruby base x missing");
    let vrtx = v_ruby_rt_x.expect("vertical ruby rt x missing");
    assert!(vrtx > vrbx, "vertical over-ruby must sit right of base");
    assert!(
        !v_ruby_emph_x.is_empty() && v_ruby_emph_x.iter().all(|&mx| mx < vrbx),
        "vertical emphasis on over-ruby must shift to left side ({v_ruby_emph_x:?} vs base x={vrbx})"
    );
}

#[test]
fn batch_b_vertical_column_span_all_and_column_fill_balance() {
    let fonts = load_ja_fonts();
    // 1. Vertical `column-span: all` with clipped horizontal `column-rule`.
    let span_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 160mm 160mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 11pt; line-height: 1.7; }
        .cols { column-count: 2; column-gap: 14pt; column-rule: 1pt solid #445566; }
        .span-head { column-span: all; font-size: 14pt; }
    </style></head><body>
        <div class="cols">
            <h2 class="span-head">全段通し見出し</h2>
            <p>第一段本文テキストが続く。縦組二段組の段通し見出しの左側から開始する。</p>
            <p style="break-before: column;">第二段にも文章が流れて均等に配置されることを確認するテスト段落である。</p>
        </div>
    </body></html>"#;
    let doc = prepare_document(span_html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let page = &tree.pages[0];

    let mut head_x = None;
    let mut body_max_x = f32::NEG_INFINITY;
    let mut rule_x2 = None;
    for ti in &page.items {
        match &ti.item {
            DrawItem::TextRun { x, text, .. } => {
                if text.contains("全段") {
                    head_x = Some(*x);
                } else if text.contains("第一段") || text.contains("第二段") {
                    body_max_x = body_max_x.max(*x);
                }
            }
            DrawItem::Line {
                x1,
                x2,
                y1,
                y2,
                color,
                ..
            } => {
                let rgb = color.to_rgba_fallback();
                if (y1 - y2).abs() < 0.5 && rgb.r == 0x44 && rgb.g == 0x55 && rgb.b == 0x66 {
                    rule_x2 = Some(x1.max(*x2));
                }
            }
            _ => {}
        }
    }
    let hx = head_x.expect("column-span: all heading missing");
    assert!(
        body_max_x < hx - 4.0,
        "vertical multi-column body (max_x={body_max_x}) must start to the left of column-span heading (x={hx})"
    );
    let rx2 = rule_x2.expect("horizontal vertical-mode column-rule missing");
    assert!(
        rx2 < hx,
        "horizontal column-rule right edge ({rx2}) must be clipped to the left of column-span heading ({hx})"
    );

    // 2. Vertical `column-fill: balance` splits 4 short columns into 2 top + 2 bottom bands.
    let bal_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 160mm 160mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 11pt; line-height: 1.8; }
        .bal { column-count: 2; column-gap: 14pt; column-fill: balance; }
    </style></head><body>
        <div class="bal">
            <p>一行目</p>
            <p>二行目</p>
            <p>三行目</p>
            <p>四行目</p>
        </div>
    </body></html>"#;
    let bdoc = prepare_document(bal_html, &[]);
    let btree = paginate_document(&bdoc, &fonts).unwrap();
    let bpage = &btree.pages[0];
    let mid_y = bpage.size.height_pt * 0.5;
    let mut top_band = 0usize;
    let mut bot_band = 0usize;
    for ti in &bpage.items {
        if let DrawItem::TextRun {
            baseline_y, text, ..
        } = &ti.item
            && matches!(text.as_str(), "一行目" | "二行目" | "三行目" | "四行目")
        {
            if *baseline_y < mid_y {
                top_band += 1;
            } else {
                bot_band += 1;
            }
        }
    }
    assert_eq!(
        (top_band, bot_band),
        (2, 2),
        "vertical column-fill: balance must split 4 lines evenly into 2 top + 2 bottom (got top={top_band}, bot={bot_band})"
    );
}

#[test]
fn batch_b_gyodori_page_start_trim_horizontal_and_vertical() {
    let fonts = load_ja_fonts();

    // Horizontal: compare page-start heading with vs without `-sorane-gyodori-trim: auto`.
    let make_h = |trim_css: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><head><style>
            @page {{ size: 120mm 140mm; margin: 15mm; }}
            body {{ font-size: 10pt; line-height: 1.8; }}
            h2 {{ font-size: 12pt; -sorane-gyodori: 3; margin: 0; {trim_css} }}
            p {{ margin: 0; }}
        </style></head><body><h2>見出し</h2><p>本文の開始行である。</p></body></html>"#
        )
    };
    let h_default = paginate_document(&prepare_document(&make_h(""), &[]), &fonts).unwrap();
    let h_trimmed = paginate_document(
        &prepare_document(&make_h("-sorane-gyodori-trim: auto;"), &[]),
        &fonts,
    )
    .unwrap();
    let find_y = |tree: &sorane_typeset::layout::FragmentTree, needle: &str| -> f32 {
        tree.pages[0]
            .items
            .iter()
            .find_map(|ti| match &ti.item {
                DrawItem::TextRun {
                    baseline_y, text, ..
                } if text.contains(needle) => Some(*baseline_y),
                _ => None,
            })
            .expect("target text missing")
    };
    let y_def = find_y(&h_default, "見出し");
    let y_trim = find_y(&h_trimmed, "見出し");
    assert!(
        y_trim < y_def - 5.0,
        "horizontal page-start -sorane-gyodori-trim: auto (y={y_trim}) must sit higher than centered gyodori (y={y_def})"
    );

    // Vertical: compare page-start heading with vs without `margin-trim: block-start`.
    let make_v = |trim_css: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><head><style>
            @page {{ size: 120mm 140mm; margin: 15mm; }}
            body {{ writing-mode: vertical-rl; font-size: 10pt; line-height: 1.8; }}
            h2 {{ font-size: 12pt; -sorane-gyodori: 3; margin: 0; {trim_css} }}
            p {{ margin: 0; }}
        </style></head><body><h2>縦見出し</h2><p>縦組本文の開始行である。</p></body></html>"#
        )
    };
    let v_default = paginate_document(&prepare_document(&make_v(""), &[]), &fonts).unwrap();
    let v_trimmed = paginate_document(
        &prepare_document(&make_v("margin-trim: block-start;"), &[]),
        &fonts,
    )
    .unwrap();
    let find_x = |tree: &sorane_typeset::layout::FragmentTree, needle: &str| -> f32 {
        tree.pages[0]
            .items
            .iter()
            .find_map(|ti| match &ti.item {
                DrawItem::TextRun { x, text, .. } if text.contains(needle) => Some(*x),
                _ => None,
            })
            .expect("vertical target text missing")
    };
    let x_def = find_x(&v_default, "縦見出し");
    let x_trim = find_x(&v_trimmed, "縦見出し");
    assert!(
        x_trim > x_def + 5.0,
        "vertical page-start margin-trim: block-start (x={x_trim}) must sit closer to right start edge than centered gyodori (x={x_def})"
    );
}

#[test]
fn batch_c_warichu_line_end_splitting_and_auto_brackets() {
    let fonts = load_ja_fonts();
    // 1. Horizontal warichu with auto brackets and line-end splitting.
    let h_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 70mm 100mm; margin: 10mm; }
        body { font-size: 10pt; line-height: 1.8; }
        .w { -sorane-warichu-brackets: auto; }
    </style></head><body>
        <p>前置き文章九文字<span class="sorane-warichu w">これは行末を跨いで二行に分割される割注テキストです</span>後続文。</p>
    </body></html>"#;
    let h_doc = prepare_document(h_html, &[]);
    let h_tree = paginate_document(&h_doc, &fonts).unwrap();
    let h_page = &h_tree.pages[0];
    let mut has_open = false;
    let mut has_close = false;
    let mut warichu_ys = Vec::new();
    for ti in &h_page.items {
        if let DrawItem::TextRun {
            baseline_y,
            font_size_pt,
            text,
            ..
        } = &ti.item
        {
            if text.contains('（') && *font_size_pt >= 9.0 {
                has_open = true;
            }
            if text.contains('）') && *font_size_pt >= 9.0 {
                has_close = true;
            }
            if *font_size_pt <= 5.5 && !text.trim().is_empty() {
                warichu_ys.push(*baseline_y);
            }
        }
    }
    assert!(
        has_open && has_close,
        "horizontal -sorane-warichu-brackets: auto must emit full-size （ and ）"
    );
    let min_y = warichu_ys.iter().copied().fold(f32::INFINITY, f32::min);
    let max_y = warichu_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_y - min_y > 14.0,
        "horizontal warichu must split across line-end boundary (y span = {:.1}pt)",
        max_y - min_y
    );

    // 2. Vertical warichu with auto brackets and line-end splitting.
    let v_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 100mm 70mm; margin: 10mm; }
        body { writing-mode: vertical-rl; font-size: 10pt; line-height: 1.8; }
        .w { -sorane-warichu-brackets: auto; }
    </style></head><body>
        <p>前置き文章九文字<span class="sorane-warichu w">これは行末を跨いで二行に分割される割注テキストです</span>後続文。</p>
    </body></html>"#;
    let v_doc = prepare_document(v_html, &[]);
    let v_tree = paginate_document(&v_doc, &fonts).unwrap();
    let v_page = &v_tree.pages[0];
    let mut v_open = false;
    let mut v_close = false;
    let mut v_warichu_xs = Vec::new();
    for ti in &v_page.items {
        if let DrawItem::TextRun {
            x,
            font_size_pt,
            text,
            ..
        } = &ti.item
        {
            if text.contains('（') && *font_size_pt >= 9.0 {
                v_open = true;
            }
            if text.contains('）') && *font_size_pt >= 9.0 {
                v_close = true;
            }
            if *font_size_pt <= 5.5 && !text.trim().is_empty() {
                v_warichu_xs.push(*x);
            }
        }
    }
    assert!(
        v_open && v_close,
        "vertical -sorane-warichu-brackets: auto must emit full-size （ and ）"
    );
    let min_x = v_warichu_xs.iter().copied().fold(f32::INFINITY, f32::min);
    let max_x = v_warichu_xs
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_x - min_x > 14.0,
        "vertical warichu must split across column-end boundary (x span = {:.1}pt)",
        max_x - min_x
    );
}

#[test]
fn batch_c_ruby_overhang_none_and_ruby_merge_modes() {
    let fonts = load_ja_fonts();
    // 1. `ruby-overhang: none` vs `auto` in horizontal mode.
    let make_overhang = |val: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><head><style>
            @page {{ size: 120mm 80mm; margin: 15mm; }}
            body {{ font-size: 12pt; }}
            ruby {{ ruby-overhang: {val}; }}
        </style></head><body><p>あの<ruby>漢<rt>かんじよみ</rt></ruby>の終</p></body></html>"#
        )
    };
    let h_auto = paginate_document(&prepare_document(&make_overhang("auto"), &[]), &fonts).unwrap();
    let h_none = paginate_document(&prepare_document(&make_overhang("none"), &[]), &fonts).unwrap();
    let tail_x = |tree: &sorane_typeset::layout::FragmentTree| -> f32 {
        tree.pages[0]
            .items
            .iter()
            .find_map(|ti| match &ti.item {
                DrawItem::TextRun { x, text, .. } if text.contains("の終") => Some(*x),
                _ => None,
            })
            .expect("tail text missing")
    };
    assert!(
        tail_x(&h_none) > tail_x(&h_auto) + 2.0,
        "ruby-overhang: none (tail_x={}) must reserve full ruby width vs auto (tail_x={})",
        tail_x(&h_none),
        tail_x(&h_auto)
    );

    // 2. `ruby-merge: separate` vs `collapse` vs `auto` (vertical).
    let merge_html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 120mm 120mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 12pt; }
        .sep { ruby-merge: separate; }
        .col { ruby-merge: collapse; }
        .aut { ruby-merge: auto; }
    </style></head><body>
        <p><ruby class="sep">東<rt>とう</rt>京<rt>きょう</rt></ruby></p>
        <p><ruby class="col">東<rt>とう</rt>京<rt>きょう</rt></ruby></p>
        <p><ruby class="aut">一<rt>いちじ</rt>日<rt>にち</rt></ruby></p>
    </body></html>"#;
    let mdoc = prepare_document(merge_html, &[]);
    let mtree = paginate_document(&mdoc, &fonts).unwrap();
    let runs: Vec<(&str, f32)> = mtree.pages[0]
        .items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun {
                text, font_size_pt, ..
            } => Some((text.as_str(), *font_size_pt)),
            _ => None,
        })
        .collect();
    assert!(
        runs.iter().any(|(t, fs)| *t == "東" && *fs >= 11.0)
            && runs.iter().any(|(t, fs)| *t == "京" && *fs >= 11.0),
        "ruby-merge: separate must keep mono-ruby base runs separate: {runs:?}"
    );
    assert!(
        runs.iter().any(|(t, fs)| *t == "東京" && *fs >= 11.0),
        "ruby-merge: collapse must merge into single group-ruby base run: {runs:?}"
    );
    assert!(
        runs.iter().any(|(t, fs)| *t == "一日" && *fs >= 11.0),
        "ruby-merge: auto must promote overflowing reading (3 chars > 2*1) into jukugo-ruby: {runs:?}"
    );
}

#[test]
fn batch_c_vertical_aijirushi_upright_right_shoulder() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 120mm 120mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 12pt; line-height: 2.0; }
        .fn { float: footnote; }
    </style></head><body>
        <p>縦組本文の語句<span class="fn">これは縦組脚注の解説です。</span>に続く文。</p>
    </body></html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let page = &tree.pages[0];

    let mut body_x = None;
    let mut call_run = None;
    for ti in &page.items {
        if let DrawItem::TextRun {
            x,
            rotation_deg,
            text,
            ..
        } = &ti.item
        {
            if text.contains("縦組本文") {
                body_x = Some(*x);
            }
            if ti.tag != SemanticTag::Footnote && text.trim() == "[1]" {
                call_run = Some((*x, *rotation_deg));
            }
        }
    }
    let bx = body_x.expect("vertical body text missing");
    let (cx, rot) = call_run.expect("vertical footnote call label '[1]' missing");
    assert!(
        rot.abs() < 0.01,
        "JLREQ §4.2.5 合印 call mark '1' must be upright TCY (rotation_deg={rot}), not 90° rotated"
    );
    assert!(
        cx > bx,
        "JLREQ §4.2.5 合印 call mark (x={cx}) must sit on the right shoulder of body column (x={bx})"
    );
}

#[test]
fn batch_d1_extended_jlreq_classes_and_line_break_strict_vs_loose() {
    assert_eq!(
        classify_jlreq_detailed('々'),
        JlreqDetailedClass::IterationMark
    );
    assert_eq!(
        classify_jlreq_detailed('〻'),
        JlreqDetailedClass::IterationMark
    );
    assert_eq!(
        classify_jlreq_detailed('ー'),
        JlreqDetailedClass::ProlongedSound
    );
    assert_eq!(
        classify_jlreq_detailed('０'),
        JlreqDetailedClass::GroupedNumber
    );
    assert_eq!(
        classify_jlreq_detailed('㎡'),
        JlreqDetailedClass::UnitSymbol
    );
    assert_eq!(
        classify_jlreq_detailed(' '),
        JlreqDetailedClass::WesternSpace
    );

    assert!(is_inseparable_pair('5', '㎡'));
    assert!(is_inseparable_pair('２', '㎝'));

    // `strict` prohibits `cl-09` (々), `cl-10` (ー), `cl-11` (っ), and `cl-03` (〜);
    // `normal` allows `cl-11` (っ) and `cl-03` (〜) while keeping `cl-09`/`cl-10`;
    // `loose` allows all four.
    assert!(is_kinsoku_no_start('々', LineBreak::Strict));
    assert!(is_kinsoku_no_start('ー', LineBreak::Strict));
    assert!(is_kinsoku_no_start('っ', LineBreak::Strict));
    assert!(is_kinsoku_no_start('〜', LineBreak::Strict));

    assert!(is_kinsoku_no_start('々', LineBreak::Normal));
    assert!(is_kinsoku_no_start('ー', LineBreak::Normal));
    assert!(!is_kinsoku_no_start('っ', LineBreak::Normal));
    assert!(!is_kinsoku_no_start('〜', LineBreak::Normal));

    assert!(!is_kinsoku_no_start('々', LineBreak::Loose));
    assert!(!is_kinsoku_no_start('ー', LineBreak::Loose));
    assert!(!is_kinsoku_no_start('っ', LineBreak::Loose));
    assert!(!is_kinsoku_no_start('〜', LineBreak::Loose));
    assert!(is_kinsoku_no_start('。', LineBreak::Loose));
}

#[test]
fn batch_d2_widow_chars_prevention_horizontal_and_vertical() {
    let fonts = load_ja_fonts();

    // 1. Horizontal: 10pt text in 62pt measure fits 6 fullwidth chars on line 1, leaving 1 char + period ("七。") on line 2.
    let make_h = |widow_css: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><head><style>
            @page {{ size: 62pt 120pt; margin: 0; }}
            body {{ font-size: 10pt; line-height: 1.5; margin: 0; }}
            p {{ margin: 0; {widow_css} }}
        </style></head><body><p>一二三四五六七。</p></body></html>"#
        )
    };
    let h_off = paginate_document(&prepare_document(&make_h(""), &[]), &fonts).unwrap();
    let h_on = paginate_document(
        &prepare_document(&make_h("-sorane-widow-chars: 2;"), &[]),
        &fonts,
    )
    .unwrap();
    let collect_h_lines = |tree: &sorane_typeset::layout::FragmentTree| -> Vec<String> {
        let mut by_y: std::collections::BTreeMap<i32, String> = std::collections::BTreeMap::new();
        for ti in &tree.pages[0].items {
            if let DrawItem::TextRun {
                baseline_y, text, ..
            } = &ti.item
            {
                by_y.entry((*baseline_y * 10.0).round() as i32)
                    .or_default()
                    .push_str(text);
            }
        }
        by_y.into_values().collect()
    };
    let lines_off = collect_h_lines(&h_off);
    let lines_on = collect_h_lines(&h_on);
    assert_eq!(
        lines_off.len(),
        2,
        "baseline must wrap into 2 lines: {lines_off:?}"
    );
    assert_eq!(
        lines_on.len(),
        2,
        "widow-rebalanced must stay 2 lines: {lines_on:?}"
    );
    let last_non_punct = |s: &str| s.chars().filter(|&c| c != '。').count();
    assert_eq!(
        last_non_punct(lines_off.last().unwrap()),
        1,
        "baseline should leave 1 char + period on last line: {lines_off:?}"
    );
    assert!(
        last_non_punct(lines_on.last().unwrap()) >= 2,
        "-sorane-widow-chars: 2 must pull at least 1 char to final line: {lines_on:?}"
    );

    // 2. Vertical: same 1-char widow test in vertical-rl.
    let make_v = |widow_css: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><head><style>
            @page {{ size: 120pt 62pt; margin: 0; }}
            body {{ writing-mode: vertical-rl; font-size: 10pt; line-height: 1.5; margin: 0; }}
            p {{ margin: 0; {widow_css} }}
        </style></head><body><p>一二三四五六七。</p></body></html>"#
        )
    };
    let v_off = paginate_document(&prepare_document(&make_v(""), &[]), &fonts).unwrap();
    let v_on = paginate_document(
        &prepare_document(&make_v("-sorane-widow-chars: 2;"), &[]),
        &fonts,
    )
    .unwrap();
    let collect_v_cols = |tree: &sorane_typeset::layout::FragmentTree| -> Vec<String> {
        let mut by_x: std::collections::BTreeMap<i32, String> = std::collections::BTreeMap::new();
        for ti in &tree.pages[0].items {
            if let DrawItem::TextRun { x, text, .. } = &ti.item {
                by_x.entry(-((*x * 10.0).round() as i32))
                    .or_default()
                    .push_str(text);
            }
        }
        by_x.into_values().collect()
    };
    let vlines_off = collect_v_cols(&v_off);
    let vlines_on = collect_v_cols(&v_on);
    assert_eq!(
        vlines_off.len(),
        2,
        "vertical baseline must wrap into 2 cols: {vlines_off:?}"
    );
    assert_eq!(
        vlines_on.len(),
        2,
        "vertical widow-rebalanced must stay 2 cols: {vlines_on:?}"
    );
    assert_eq!(
        last_non_punct(vlines_off.last().unwrap()),
        1,
        "vertical baseline should leave 1 char + period on last col: {vlines_off:?}"
    );
    assert!(
        last_non_punct(vlines_on.last().unwrap()) >= 2,
        "vertical -sorane-widow-chars: 2 must pull at least 1 char to final col: {vlines_on:?}"
    );
}

#[test]
fn batch_d3_vertical_sideways_latin_central_baseline_precision() {
    let fonts = load_ja_fonts();
    let off_em = fonts.face_central_baseline_offset_em(FontId(0));
    assert!(
        (0.15..=0.55).contains(&off_em),
        "face_central_baseline_offset_em must lie within [0.15, 0.55], got {off_em}"
    );

    let items = vec![VerticalInlineItem::Text {
        text: "和ABC文".to_owned(),
        font_size_pt: 12.0,
        bold: false,
        mono: false,
        font_family: None,
        color: ColorRgba::BLACK,
        orientation: TextOrientation::Mixed,
        emphasis: None,
        href: None,
        footnote_call: None,
        underline: false,
        line_through: false,
        inline_bg: None,
        letter_spacing_pt: 0.0,
    }];
    let lines = layout_vertical_items_with_policy(
        &items,
        200.0,
        VerticalTextPolicy::default(),
        HangingPunctuation::None,
        1.7,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    let latin_run = lines[0]
        .runs
        .iter()
        .find(|r| r.text == "ABC")
        .expect("rotated Latin run missing");
    assert!((latin_run.rotation_deg - 90.0).abs() < 0.01);
    let expected = -(12.0 * fonts.face_central_baseline_offset_em(latin_run.font_id));
    assert!(
        (latin_run.cross_offset_pt - expected).abs() < 0.001,
        "rotated Latin cross_offset_pt ({}) must match font central baseline ({expected})",
        latin_run.cross_offset_pt
    );
}

#[test]
fn batch_d4_kanbun_kundoku_semantic_classes_and_unicode_block() {
    let fonts = load_ja_fonts();

    // 1. Direct vertical API test with explicit KanbunAnnotation + Unicode Kanbun U+3190..=U+319F.
    let items = vec![
        VerticalInlineItem::Text {
            text: "学㆑時".to_owned(),
            font_size_pt: 12.0,
            bold: false,
            mono: false,
            font_family: None,
            color: ColorRgba::BLACK,
            orientation: TextOrientation::Mixed,
            emphasis: None,
            href: None,
            footnote_call: None,
            underline: false,
            line_through: false,
            inline_bg: None,
            letter_spacing_pt: 0.0,
        },
        VerticalInlineItem::KanbunAnnotation {
            kind: KanbunMarkKind::Okurigana,
            text: "ニ".to_owned(),
            font_size_pt: 12.0,
            bold: false,
            color: ColorRgba::BLACK,
        },
        VerticalInlineItem::KanbunAnnotation {
            kind: KanbunMarkKind::Tateten,
            text: "㆐".to_owned(),
            font_size_pt: 12.0,
            bold: false,
            color: ColorRgba::BLACK,
        },
    ];
    let lines = layout_vertical_items_with_policy(
        &items,
        200.0,
        VerticalTextPolicy::default(),
        HangingPunctuation::None,
        1.8,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert_eq!(lines.len(), 1);
    let kaeri = lines[0]
        .runs
        .iter()
        .find(|r| r.cross_offset_pt < -3.0 && r.font_size_pt < 7.0)
        .expect("Unicode ㆑ kaeriten run on bottom-left missing");
    let okuri = lines[0]
        .runs
        .iter()
        .find(|r| r.cross_offset_pt > 3.0 && r.font_size_pt < 7.0)
        .expect("okurigana run on bottom-right missing");
    let tate = lines[0]
        .runs
        .iter()
        .find(|r| r.cross_offset_pt.abs() < 0.01 && r.font_size_pt < 7.0)
        .expect("tateten centered run missing");
    assert!(kaeri.cross_offset_pt < 0.0 && okuri.cross_offset_pt > 0.0);
    assert!(tate.advance_pt > 0.0);

    // 2. End-to-end HTML/CSS semantic classes + Unicode Kanbun + deterministic PDF output.
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 120mm 140mm; margin: 15mm; }
        body { writing-mode: vertical-rl; font-size: 12pt; line-height: 2.0; }
    </style></head><body>
        <p>子曰<span class="sorane-okurigana">ク</span>、学<span class="sorane-okurigana">ビテ</span>而時<span class="sorane-okurigana">ニ</span>習<span class="sorane-kaeriten">レ</span><span class="sorane-okurigana">フ</span>之<span class="sorane-okurigana">ヲ</span>、不<span class="sorane-kaeriten">二</span>亦説<span class="sorane-kaeriten">一</span>乎。漢㆐字㆑学㆒。</p>
    </body></html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let page = &tree.pages[0];

    let mut base_x = None;
    let mut has_left_kaeri = false;
    let mut has_right_okuri = false;
    for ti in &page.items {
        if let DrawItem::TextRun {
            x,
            font_size_pt,
            text,
            ..
        } = &ti.item
        {
            if text.contains("子曰") && *font_size_pt >= 11.0 {
                base_x = Some(*x);
            }
            if let Some(bx) = base_x
                && *font_size_pt < 7.0
            {
                if *x < bx - 3.0 {
                    has_left_kaeri = true;
                } else if *x > bx + 3.0 {
                    has_right_okuri = true;
                }
            }
        }
    }
    assert!(
        has_left_kaeri && has_right_okuri,
        "HTML Kanbun must position kaeriten on left ({has_left_kaeri}) and okurigana on right ({has_right_okuri})"
    );

    let pdf1 = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let pdf2 = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "Kanbun PDF must be byte-for-byte deterministic");
}
