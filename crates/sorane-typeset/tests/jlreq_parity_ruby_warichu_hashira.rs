// SPDX-License-Identifier: MIT OR Apache-2.0

//! W3C JLREQ Horizontal/Vertical Parity, Ruby Overhang & Edge Alignment (§3.3.3–§3.3.4),
//! Horizontal Warichu (§3.4), Horizontal Emphasis Marks (§3.5), and Vertical `@page` Margin Boxes
//! (小口柱・縦組ノンブル, §2.6) integration tests.

use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::{
        ColorRgba, HorizontalTextPolicy, InlineLayoutOptions, InlineRuby, InlineSpan,
        InlineWarichu, layout_inline_spans_with_policy,
    },
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::PdfOptions,
    prepare_document, render_html_to_pdf,
    style::{HangingPunctuation, LineBreak, RubyAlign, RubyPosition, TextOrientation},
    vertical::{
        VerticalInlineItem, VerticalLayoutOptions, VerticalTextPolicy,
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

fn plain_h_span(text: &str, size_pt: f32) -> InlineSpan {
    InlineSpan::plain(text.to_owned(), size_pt, false, false, ColorRgba::BLACK)
}

fn ruby_h_span(base: &str, ruby: &str, size_pt: f32) -> InlineSpan {
    InlineSpan {
        inline_ruby: Some(InlineRuby {
            base_text: base.to_owned(),
            ruby_text: ruby.to_owned(),
            position: RubyPosition::Over,
            align: RubyAlign::SpaceAround,
            ruby_color: ColorRgba::BLACK,
            ruby_paint: None,
        }),
        ..plain_h_span(base, size_pt)
    }
}

fn plain_v_item(text: &str, size_pt: f32) -> VerticalInlineItem {
    VerticalInlineItem::Text {
        text: text.to_owned(),
        font_size_pt: size_pt,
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
    }
}

fn ruby_v_item(base: &str, ruby: &str, size_pt: f32) -> VerticalInlineItem {
    VerticalInlineItem::Ruby {
        base: base.to_owned(),
        ruby_text: ruby.to_owned(),
        font_size_pt: size_pt,
        bold: false,
        color: ColorRgba::BLACK,
        ruby_position: RubyPosition::Over,
        ruby_align: RubyAlign::SpaceAround,
        href: None,
    }
}

#[test]
fn horizontal_text_emphasis_emits_centered_marks_above_each_character() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 120mm 100mm; margin: 15mm; }
        body { font-size: 12pt; }
        .em { text-emphasis: filled dot; }
    </style></head><body>
        <p>本文の<span class="em">重要語</span>を確認する。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");
    let base_run = tree.pages[0]
        .items
        .iter()
        .find_map(|it| match &it.item {
            DrawItem::TextRun {
                x,
                baseline_y,
                text,
                font_size_pt,
                ..
            } if text == "重要語" => Some((*x, *baseline_y, *font_size_pt)),
            _ => None,
        })
        .expect("expected emphasized base run '重要語'");

    let marks: Vec<(f32, f32, f32)> = tree.pages[0]
        .items
        .iter()
        .filter_map(|it| match (&it.tag, &it.item) {
            (
                SemanticTag::Artifact,
                DrawItem::TextRun {
                    x,
                    baseline_y,
                    font_size_pt,
                    ..
                },
            ) if *font_size_pt <= 7.0 && *baseline_y < base_run.1 => {
                Some((*x, *baseline_y, *font_size_pt))
            }
            _ => None,
        })
        .collect();

    assert_eq!(
        marks.len(),
        3,
        "expected 3 horizontal emphasis marks above '重要語', got {marks:?}"
    );
    for (i, &(mx, my, mfs)) in marks.iter().enumerate() {
        assert!(
            my < base_run.1 - 6.0,
            "emphasis mark {i} must sit above base baseline: mark_y={my}, base_y={}",
            base_run.1
        );
        assert!(
            (mfs - 6.0).abs() < 0.5,
            "emphasis mark {i} font size should be ~0.5em (6pt), got {mfs}"
        );
        let expected_center = base_run.0 + (i as f32 + 0.5) * 12.0;
        assert!(
            (mx - expected_center).abs() < 6.0,
            "emphasis mark {i} should be centered near {expected_center}, got {mx}"
        );
    }

    // End-to-end PDF determinism check.
    let (_, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf1");
    let (_, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf2");
    assert_eq!(
        pdf1, pdf2,
        "horizontal text-emphasis PDF must be deterministic"
    );
}

#[test]
fn jlreq_333_horizontal_ruby_overhang_respects_neighbor_classes() {
    let fonts = load_ja_fonts();
    let policy = HorizontalTextPolicy {
        line_break: LineBreak::Strict,
        ..Default::default()
    };

    // Base '漢' (12pt) with 4-char ruby 'かんじよ' (4 * 6pt = 24pt, excess = 12pt -> half = 6pt each side).
    // Case 1: flanked by kana 'あ' and 'い' (1.0 ruby-em = 6pt overhang allowed on each side!).
    // Effective ruby slot width should collapse from 24pt to 12pt (zero gap around '漢')!
    let kana_line = layout_inline_spans_with_policy(
        &[
            plain_h_span("あ", 12.0),
            ruby_h_span("漢", "かんじよ", 12.0),
            plain_h_span("い", 12.0),
        ],
        200.0,
        InlineLayoutOptions::default(),
        policy,
        &fonts,
    );
    assert_eq!(kana_line.len(), 1);
    assert!(
        (kana_line[0].inline_size_pt - 36.0).abs() < 0.5,
        "kana-flanked ruby should overhang 6pt each side for solid 36pt line, got {}",
        kana_line[0].inline_size_pt
    );
    let kana_ruby = kana_line[0].runs[1].inline_ruby.as_ref().expect("ruby box");
    assert!(
        kana_ruby.ruby_start_x_pt < -5.0,
        "ruby should overhang leftward onto 'あ': ruby_start_x_pt={}",
        kana_ruby.ruby_start_x_pt
    );

    // Case 2: flanked by kanji '字' and '語' (0.5 ruby-em = 3pt overhang allowed on each side).
    // Effective ruby slot width = 24 - 3 - 3 = 18pt -> total line = 12 + 18 + 12 = 42pt.
    let kanji_line = layout_inline_spans_with_policy(
        &[
            plain_h_span("字", 12.0),
            ruby_h_span("漢", "かんじよ", 12.0),
            plain_h_span("語", 12.0),
        ],
        200.0,
        InlineLayoutOptions::default(),
        policy,
        &fonts,
    );
    assert!(
        (kanji_line[0].inline_size_pt - 42.0).abs() < 0.5,
        "kanji-flanked ruby should overhang 3pt each side (42pt total), got {}",
        kanji_line[0].inline_size_pt
    );

    // Case 3: flanked by punctuation '「' and '」' (0 overhang allowed).
    // Effective ruby slot width stays 24pt (wider than kana_line and kanji_line).
    let punct_line = layout_inline_spans_with_policy(
        &[
            plain_h_span("「", 12.0),
            ruby_h_span("漢", "かんじよ", 12.0),
            plain_h_span("」", 12.0),
        ],
        200.0,
        InlineLayoutOptions::default(),
        policy,
        &fonts,
    );
    let punct_ruby_w = punct_line[0].runs[1].advance_pt;
    assert!(
        (punct_ruby_w - 24.0).abs() < 0.5,
        "punctuation-flanked ruby must NOT overhang (24pt slot), got {punct_ruby_w}"
    );
}

#[test]
fn jlreq_334_line_start_shoulder_and_line_end_foot_alignment_horizontal_and_vertical() {
    let fonts = load_ja_fonts();
    let h_policy = HorizontalTextPolicy {
        line_break: LineBreak::Strict,
        ..Default::default()
    };
    let v_policy = VerticalTextPolicy {
        line_break: LineBreak::Strict,
        ..Default::default()
    };

    // Line-start shoulder alignment (行頭肩付き):
    // '漢'(12pt) with 'かんじ'(18pt, excess = 6pt) followed by kana 'あ'(12pt, cap = 6pt).
    // At line start, ruby MUST NOT overhang leftward (< 0) and should overhang full 6pt rightward onto 'あ',
    // keeping base flush at x=0 and total width = 24pt!
    let h_start = layout_inline_spans_with_policy(
        &[ruby_h_span("漢", "かんじ", 12.0), plain_h_span("あ", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    let h_start_ruby = h_start[0].runs[0].inline_ruby.as_ref().unwrap();
    assert!(
        h_start_ruby.base_start_x_pt.abs() < 0.1 && h_start_ruby.ruby_start_x_pt.abs() < 0.1,
        "horizontal line-start ruby must flush-align base & ruby at 0 (肩付き): base={}, ruby={}",
        h_start_ruby.base_start_x_pt,
        h_start_ruby.ruby_start_x_pt
    );
    assert!(
        (h_start[0].inline_size_pt - 24.0).abs() < 0.5,
        "horizontal line-start ruby should overhang full 6pt onto following 'あ' (24pt total), got {}",
        h_start[0].inline_size_pt
    );

    // Line-end foot alignment (行末足付き):
    // 'あ'(12pt) followed by '漢'(12pt) with 'かんじ'(18pt, excess = 6pt).
    // At line end, ruby MUST NOT overhang rightward beyond the line end, absorbing full 6pt leftward onto 'あ'!
    let h_end = layout_inline_spans_with_policy(
        &[plain_h_span("あ", 12.0), ruby_h_span("漢", "かんじ", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    let h_end_ruby = h_end[0].runs[1].inline_ruby.as_ref().unwrap();
    assert!(
        (h_end[0].inline_size_pt - 24.0).abs() < 0.5,
        "horizontal line-end ruby should overhang full 6pt onto preceding 'あ' (24pt total), got {}",
        h_end[0].inline_size_pt
    );
    assert!(
        (h_end_ruby.ruby_start_x_pt + h_end_ruby.ruby_width_pt - h_end_ruby.width_pt).abs() < 0.5,
        "horizontal line-end ruby must end flush with line foot (足付き): start={}, rw={}, slot={}",
        h_end_ruby.ruby_start_x_pt,
        h_end_ruby.ruby_width_pt,
        h_end_ruby.width_pt
    );

    // Vertical parity: line-start shoulder & line-end foot.
    let v_start = layout_vertical_items_with_policy(
        &[ruby_v_item("漢", "かんじ", 12.0), plain_v_item("あ", 12.0)],
        200.0,
        v_policy,
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert!(
        (v_start[0].inline_size_pt - 24.0).abs() < 0.5,
        "vertical line-start ruby should overhang full 6pt onto following 'あ' (24pt total), got {}",
        v_start[0].inline_size_pt
    );
    // Base run & ruby run must both start at y=0 (never negative above column head).
    assert!(
        v_start[0].runs[0].inline_offset_pt.abs() < 0.1
            && v_start[0].runs[1].inline_offset_pt.abs() < 0.1,
        "vertical line-start ruby base & annotation must flush-align at y=0: runs={:?}",
        v_start[0]
            .runs
            .iter()
            .map(|r| (&r.text, r.inline_offset_pt))
            .collect::<Vec<_>>()
    );

    let v_end = layout_vertical_items_with_policy(
        &[plain_v_item("あ", 12.0), ruby_v_item("漢", "かんじ", 12.0)],
        200.0,
        v_policy,
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert!(
        (v_end[0].inline_size_pt - 24.0).abs() < 0.5,
        "vertical line-end ruby should overhang full 6pt onto preceding 'あ' (24pt total), got {}",
        v_end[0].inline_size_pt
    );
}

#[test]
fn horizontal_warichu_splits_into_balanced_two_line_half_size_runs() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 140mm 100mm; margin: 15mm; }
        body { font-size: 12pt; }
    </style></head><body>
        <p>本則（<span class="sorane-warichu">昭和二十二年法律第四十九号</span>）を適用する。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");
    let warichu_runs: Vec<(f32, f32, String)> = tree.pages[0]
        .items
        .iter()
        .filter_map(|it| match &it.item {
            DrawItem::TextRun {
                baseline_y,
                font_size_pt,
                text,
                ..
            } if *font_size_pt <= 7.0 => Some((*baseline_y, *font_size_pt, text.clone())),
            _ => None,
        })
        .collect();

    assert_eq!(
        warichu_runs.len(),
        2,
        "expected 2 parallel half-size horizontal warichu runs (top + bottom), got {warichu_runs:?}"
    );
    assert!(
        warichu_runs[0].0 < warichu_runs[1].0 - 4.0,
        "top warichu line must sit above bottom warichu line: {warichu_runs:?}"
    );
    let combined = format!("{}{}", warichu_runs[0].2, warichu_runs[1].2);
    assert_eq!(combined, "昭和二十二年法律第四十九号");

    // Direct API test: kinsoku legality avoids starting bottom warichu line with '。'.
    let lines = layout_inline_spans_with_policy(
        &[InlineSpan {
            inline_warichu: Some(InlineWarichu {
                text: "あいう。えお".to_owned(),
            }),
            ..plain_h_span("あいう。えお", 12.0)
        }],
        200.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy::default(),
        &fonts,
    );
    let wbox = lines[0].runs[0]
        .inline_warichu
        .as_ref()
        .expect("warichu box");
    let bot_text: String = wbox.bottom_runs.iter().map(|r| r.text.as_str()).collect();
    assert!(
        !bot_text.starts_with('。'),
        "bottom warichu line must respect kinsoku and not start with '。': {bot_text:?}"
    );
}

#[test]
fn vertical_page_margin_boxes_render_side_hashira_and_tcy_folio_vertically() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page {
            size: 148mm 210mm;
            margin: 22mm 22mm 22mm 22mm;
            @left-top {
                content: string(chapter-title);
                font-size: 9pt;
            }
            @left-bottom {
                content: counter(page);
                font-size: 9pt;
                text-combine-upright: digits 2;
            }
        }
        html { writing-mode: vertical-rl; }
        body { font-size: 11pt; }
        h1 { string-set: chapter-title content(); }
    </style></head><body>
        <h1>第一章　日本語組版</h1>
        <p>縦書き書籍の小口側マージンに柱と縦組ノンブルを配置するテスト本文です。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");
    let page = &tree.pages[0];
    let left_margin_limit = page.margin_pt.left;

    // Collect Artifact runs inside the left margin (x < margin_pt.left).
    let left_margin_runs: Vec<(&str, f32, f32, f32, f32)> = page
        .items
        .iter()
        .filter_map(|it| match (&it.tag, &it.item) {
            (
                SemanticTag::Artifact,
                DrawItem::TextRun {
                    text,
                    x,
                    baseline_y,
                    advance_pt,
                    rotation_deg,
                    ..
                },
            ) if *x < left_margin_limit => {
                Some((text.as_str(), *x, *baseline_y, *advance_pt, *rotation_deg))
            }
            _ => None,
        })
        .collect();

    assert!(
        left_margin_runs
            .iter()
            .any(|(t, _, _, _, rot)| t.contains("第一章") && rot.abs() < 0.01),
        "expected upright vertical running header (小口柱) in @left-top margin box: {left_margin_runs:?}"
    );
    let header_y = left_margin_runs
        .iter()
        .find(|(t, _, _, _, _)| t.contains("第一章"))
        .map(|(_, _, y, _, _)| *y)
        .unwrap();
    let folio_run = left_margin_runs
        .iter()
        .find(|(t, _, _, _, _)| *t == "1")
        .expect("expected page number '1' in @left-bottom margin box");
    assert!(
        folio_run.2 > header_y + 100.0,
        "@left-bottom folio (y={}) must be placed near bottom below @left-top hashira (y={})",
        folio_run.2,
        header_y
    );
    assert!(
        folio_run.4.abs() < 0.01,
        "text-combine-upright: digits 2 must render folio '1' upright (rotation=0), got {}",
        folio_run.4
    );

    // End-to-end PDF generation must succeed deterministically.
    let (_, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf1");
    let (_, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf2");
    assert_eq!(pdf1, pdf2, "vertical margin-box PDF must be deterministic");
}
