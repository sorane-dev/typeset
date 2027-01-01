// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 17 integration tests (v0.6.0):
//! - WS1: Pure Rust Liang automatic hyphenation (`hyphens: auto | manual | none`),
//!   feature-gated behind `hyphenation`, integrated with greedy and Knuth-Plass line breaking.
//! - WS2: Dual-sided ruby (`<rtc>` over + under) in horizontal and vertical writing modes,
//!   and grapheme-aligned group/jukugo ruby line-splitting across line boundaries.
//! - WS3: `writing-mode: vertical-lr` real left-to-right block progression with headings,
//!   chrome frames, and deterministic PDF output.
//! - WS4: Outer-margin sidenotes (`float: sidenote`) with anchor Y alignment, vertical
//!   collision avoidance, and narrow-margin footnote fallback.
//! - WS5: Horizontal optical margin alignment (`hanging-punctuation: first | allow-end | last`)
//!   and CSS fidelity in `layout_heading` / `layout_vertical_heading` (custom font-size,
//!   font-weight, border-bottom, and inline styled spans inside headings).

use std::fs;

#[cfg(feature = "hyphenation")]
use sorane_typeset::style::Hyphens;
use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::{
        ColorRgba, HorizontalTextPolicy, InlineLayoutOptions, InlineRuby, InlineSpan,
        layout_horizontal_double_ruby, layout_inline_spans_with_policy,
    },
    layout::{DrawItem, SemanticTag},
    pdf::PdfOptions,
    render_html_to_pdf,
    style::{
        HangingPunctuation, LineBreak, RubyAlign, RubyPosition, TextAlign, TextAlignLast, TextWrap,
    },
    vertical::{
        VerticalInlineItem, VerticalLayoutOptions, VerticalTextPolicy,
        layout_vertical_items_with_policy,
    },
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

#[cfg(feature = "hyphenation")]
#[test]
fn ws1_hyphens_auto_manual_none_greedy_and_knuth_plass() {
    let fonts = load_fonts();

    let text = "Deterministic typography implementation specification optimization";
    let span = InlineSpan::plain(text.to_owned(), 11.0, false, false, ColorRgba::BLACK);

    // Narrow 115pt measure under Knuth-Plass (`text-wrap: pretty`) + `hyphens: auto`
    // should break at least one long word with a visible trailing hyphen `-`.
    let kp_auto = layout_inline_spans_with_policy(
        std::slice::from_ref(&span),
        115.0,
        InlineLayoutOptions {
            align: TextAlign::Justify,
            align_last: TextAlignLast::Left,
            line_height_override: Some(1.4),
            first_line_indent_pt: 0.0,
        },
        HorizontalTextPolicy {
            text_wrap: TextWrap::Pretty,
            hyphens: Hyphens::Auto,
            ..Default::default()
        },
        &fonts,
    );
    let kp_auto_lines: Vec<String> = kp_auto
        .iter()
        .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>())
        .collect();
    assert!(
        kp_auto_lines.iter().any(|l| l.trim_end().ends_with('-')),
        "expected Knuth-Plass with hyphens: auto to hyphenate at least one word, got {kp_auto_lines:?}"
    );

    // Greedy (`text-wrap: wrap`) + `hyphens: auto` should also hyphenate cleanly.
    let greedy_auto = layout_inline_spans_with_policy(
        std::slice::from_ref(&span),
        115.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Wrap,
            hyphens: Hyphens::Auto,
            ..Default::default()
        },
        &fonts,
    );
    let greedy_auto_lines: Vec<String> = greedy_auto
        .iter()
        .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>())
        .collect();
    assert!(
        greedy_auto_lines
            .iter()
            .any(|l| l.trim_end().ends_with('-')),
        "expected greedy wrap with hyphens: auto to hyphenate, got {greedy_auto_lines:?}"
    );

    // `hyphens: none` must suppress even manual `&shy;` soft hyphens.
    let shy_span = InlineSpan::plain(
        "super\u{00AD}califragilistic".to_owned(),
        12.0,
        false,
        false,
        ColorRgba::BLACK,
    );
    let none_lines = layout_inline_spans_with_policy(
        std::slice::from_ref(&shy_span),
        95.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Pretty,
            hyphens: Hyphens::None,
            ..Default::default()
        },
        &fonts,
    );
    let joined_none: String = none_lines
        .iter()
        .flat_map(|l| l.runs.iter().map(|r| r.text.as_str()))
        .collect();
    assert!(
        !joined_none.contains('-') && !joined_none.contains('\u{00AD}'),
        "hyphens: none must not emit '-' or leak U+00AD, got {joined_none:?}"
    );

    // End-to-end HTML + CSS `hyphens: auto; text-wrap: pretty;` deterministic PDF.
    let html = r#"<!doctype html>
<html lang="en">
<head><style>
  @page { size: 220pt 260pt; margin: 24pt; }
  p { font-size: 10pt; text-align: justify; text-wrap: pretty; hyphens: auto; }
</style></head>
<body>
  <p>Deterministic typography implementation specification optimization and documentation.</p>
</body></html>"#;
    let (tree1, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree2, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        pdf1, pdf2,
        "hyphenated Knuth-Plass PDF must be deterministic"
    );
    assert!(pdf1.starts_with(b"%PDF-"));
    let has_hyphen_run = tree1.pages.iter().any(|p| {
        p.items.iter().any(|it| {
            matches!(&it.item, DrawItem::TextRun { text, .. } if text.trim_end().ends_with('-'))
        })
    });
    assert!(
        has_hyphen_run,
        "rendered PDF fragment tree should contain hyphenated line"
    );
}

#[test]
fn ws2_dual_sided_ruby_horizontal_and_vertical() {
    let fonts = load_fonts();

    // 1. Direct horizontal double-sided ruby geometry check.
    let span = InlineSpan::plain("漢字".to_owned(), 12.0, false, false, ColorRgba::BLACK);
    let over = InlineRuby {
        base_text: "漢字".to_owned(),
        ruby_text: "かんじ".to_owned(),
        position: RubyPosition::Over,
        align: RubyAlign::SpaceAround,
        ruby_color: ColorRgba::BLACK,
        ruby_paint: None,
    };
    let under = InlineRuby {
        base_text: "漢字".to_owned(),
        ruby_text: "Kanji".to_owned(),
        position: RubyPosition::Under,
        align: RubyAlign::Center,
        ruby_color: ColorRgba::rgb(80, 80, 120),
        ruby_paint: None,
    };
    let dbox = layout_horizontal_double_ruby(&over, &under, &span, &fonts);
    assert!(
        dbox.ruby_runs.iter().any(|r| r.y_offset_pt < 0.0),
        "double ruby must have over-baseline runs"
    );
    assert!(
        dbox.ruby_runs.iter().any(|r| r.y_offset_pt > 0.0),
        "double ruby must have under-baseline runs"
    );
    assert!(
        dbox.ascent_pt > 14.0 && dbox.descent_pt > 8.0,
        "both ascent ({}) and descent ({}) must expand for dual-sided ruby",
        dbox.ascent_pt,
        dbox.descent_pt
    );

    // 2. End-to-end HTML `<ruby><rb>漢字</rb><rt>かんじ</rt><rtc style="ruby-position: under"><rt>Kanji</rt></rtc></ruby>`.
    let html_h = r#"<!doctype html>
<html lang="ja">
<head><style>@page { size: A5; margin: 36pt; } p { font-size: 12pt; }</style></head>
<body><p>日本語の<ruby><rb>漢字</rb><rt>かんじ</rt><rtc style="ruby-position: under"><rt>Kanji</rt></rtc></ruby>組版。</p></body>
</html>"#;
    let (tree_h, pdf_h1) = render_html_to_pdf(html_h, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf_h2) = render_html_to_pdf(html_h, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf_h1, pdf_h2);
    let h_texts: String = tree_h.pages[0]
        .items
        .iter()
        .filter_map(|it| match &it.item {
            DrawItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(h_texts.contains("漢字") && h_texts.contains("かんじ") && h_texts.contains("Kanji"));

    // 3. Vertical dual-sided ruby check: both +cross (right) and -cross (left) annotations + wider pitch.
    let single_v = layout_vertical_items_with_policy(
        &[VerticalInlineItem::Ruby {
            base: "漢字".to_owned(),
            ruby_text: "かんじ".to_owned(),
            font_size_pt: 12.0,
            bold: false,
            color: ColorRgba::BLACK,
            ruby_position: RubyPosition::Over,
            ruby_align: RubyAlign::SpaceAround,
            href: None,
        }],
        200.0,
        VerticalTextPolicy::default(),
        HangingPunctuation::None,
        1.7,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    let double_v = layout_vertical_items_with_policy(
        &[VerticalInlineItem::DoubleRuby {
            base: "漢字".to_owned(),
            ruby_text: "かんじ".to_owned(),
            secondary_ruby_text: "かん字".to_owned(),
            font_size_pt: 12.0,
            bold: false,
            color: ColorRgba::BLACK,
            ruby_position: RubyPosition::Over,
            secondary_ruby_position: RubyPosition::Under,
            ruby_align: RubyAlign::SpaceAround,
            href: None,
        }],
        200.0,
        VerticalTextPolicy::default(),
        HangingPunctuation::None,
        1.7,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert!(double_v[0].runs.iter().any(|r| r.cross_offset_pt > 1.0));
    assert!(double_v[0].runs.iter().any(|r| r.cross_offset_pt < -1.0));
    assert!(
        double_v[0].line_pitch_pt > single_v[0].line_pitch_pt,
        "vertical double ruby pitch ({}) must exceed single ruby pitch ({})",
        double_v[0].line_pitch_pt,
        single_v[0].line_pitch_pt
    );
}

#[test]
fn ws2_group_ruby_splits_across_line_boundaries_horizontal_and_vertical() {
    let fonts = load_fonts();

    // Horizontal group ruby splitting in narrow 55pt measure (6 kanji = 72pt).
    let mut h_span = InlineSpan::plain(
        "東京国際空港".to_owned(),
        12.0,
        false,
        false,
        ColorRgba::BLACK,
    );
    h_span.inline_ruby = Some(InlineRuby {
        base_text: "東京国際空港".to_owned(),
        ruby_text: "とうきょうこくさいくうこう".to_owned(),
        position: RubyPosition::Over,
        align: RubyAlign::SpaceAround,
        ruby_color: ColorRgba::BLACK,
        ruby_paint: None,
    });

    for wrap in [TextWrap::Wrap, TextWrap::Pretty] {
        let lines = layout_inline_spans_with_policy(
            std::slice::from_ref(&h_span),
            55.0,
            InlineLayoutOptions::default(),
            HorizontalTextPolicy {
                text_wrap: wrap,
                ..Default::default()
            },
            &fonts,
        );
        assert!(
            lines.len() >= 2,
            "horizontal group ruby ({wrap:?}) should split across >=2 lines in 55pt measure, got {}",
            lines.len()
        );
        let collected_base: String = lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .filter_map(|r| r.inline_ruby.as_ref())
            .flat_map(|rb| rb.base_runs.iter().map(|br| br.text.as_str()))
            .collect();
        let collected_ruby: String = lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .filter_map(|r| r.inline_ruby.as_ref())
            .flat_map(|rb| rb.ruby_runs.iter().map(|rr| rr.text.as_str()))
            .collect();
        assert_eq!(collected_base, "東京国際空港");
        assert_eq!(collected_ruby, "とうきょうこくさいくうこう");
    }

    // Vertical group ruby splitting in narrow 55pt column height.
    let v_item = VerticalInlineItem::Ruby {
        base: "東京国際空港".to_owned(),
        ruby_text: "とうきょうこくさいくうこう".to_owned(),
        font_size_pt: 12.0,
        bold: false,
        color: ColorRgba::BLACK,
        ruby_position: RubyPosition::Over,
        ruby_align: RubyAlign::SpaceAround,
        href: None,
    };
    for wrap in [TextWrap::Wrap, TextWrap::Pretty] {
        let v_lines = layout_vertical_items_with_policy(
            std::slice::from_ref(&v_item),
            55.0,
            VerticalTextPolicy {
                line_break: LineBreak::Strict,
                text_wrap: wrap,
                ..Default::default()
            },
            HangingPunctuation::None,
            1.7,
            VerticalLayoutOptions::default(),
            &fonts,
        );
        assert!(
            v_lines.len() >= 2,
            "vertical group ruby ({wrap:?}) should split across >=2 columns in 55pt measure, got {}",
            v_lines.len()
        );
        let all_base: String = v_lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .filter(|r| r.cross_offset_pt.abs() < 0.1)
            .map(|r| r.text.as_str())
            .collect();
        let all_ruby: String = v_lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .filter(|r| r.cross_offset_pt > 1.0)
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(all_base, "東京国際空港");
        assert_eq!(all_ruby, "とうきょうこくさいくうこう");
    }
}

#[test]
fn ws3_vertical_lr_progresses_left_to_right_with_frames_and_pdf() {
    let fonts = load_fonts();

    let html = r#"<!doctype html>
<html lang="ja">
<head><style>
  @page { size: 300pt 220pt; margin: 24pt; }
  html, body { writing-mode: vertical-lr; font-size: 11pt; }
  blockquote { background-color: #f4f6fa; }
</style></head>
<body>
  <h1>第一見出し</h1>
  <p>左から右へ進行する縦組みレイアウトの第一段落です。複数行に折り返して列が右方向へ増えることを検証します。</p>
  <blockquote><p>引用ブロックの枠線と背景も左から右へ展開されます。</p></blockquote>
</body></html>"#;

    let (tree1, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "vertical-lr PDF must be deterministic");
    assert!(pdf1.starts_with(b"%PDF-"));
    assert!(
        !pdf1.windows(4).any(|w| w == b"/R2L"),
        "vertical-lr must not set PDF /Direction /R2L"
    );

    // Collect distinct column X positions in emission order from page 0.
    let mut col_xs: Vec<f32> = Vec::new();
    for item in &tree1.pages[0].items {
        if let DrawItem::TextRun { x, .. } = &item.item
            && col_xs.last().is_none_or(|prev| (*x - *prev).abs() > 2.0)
        {
            col_xs.push(*x);
        }
    }
    assert!(
        col_xs.len() >= 3,
        "expected >=3 vertical-lr columns on page 0, got {col_xs:?}"
    );
    // Heading starts near left margin and subsequent columns increase strictly in X.
    assert!(
        col_xs[0] < 80.0,
        "first vertical-lr column should start near left margin, got {}",
        col_xs[0]
    );
    assert!(
        col_xs.last().unwrap() > &col_xs[0],
        "vertical-lr columns must progress left-to-right: {col_xs:?}"
    );
    for pair in col_xs.windows(2) {
        assert!(
            pair[1] > pair[0],
            "each vertical-lr column must lie to the right of the previous one: {col_xs:?}"
        );
    }
}

#[test]
fn ws4_margin_sidenotes_anchor_alignment_collision_avoidance_and_fallback() {
    let fonts = load_fonts();

    // 1. Wide right margin (160pt): two sidenotes on the same/adjacent lines must land in the
    // right outer margin with strict collision avoidance (second starts below first).
    let html_wide = r#"<!doctype html>
<html lang="en">
<head><style>
  @page { size: 595pt 420pt; margin: 48pt 170pt 48pt 48pt; }
  p { font-size: 10.5pt; line-height: 1.45; }
  .sn { float: sidenote; font-size: 8.5pt; }
</style></head>
<body>
  <p>First body sentence with margin note one.<span class="sn">FirstNote explanation in outer margin.</span>
     Second body sentence right beside it.<span class="sn">SecondNote stacked cleanly underneath.</span></p>
</body></html>"#;

    let (tree, pdf1) = render_html_to_pdf(html_wide, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf2) = render_html_to_pdf(html_wide, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2);
    assert!(pdf1.starts_with(b"%PDF-"));

    let body_right_edge = 595.0 - 170.0;
    let mut first_ys = Vec::new();
    let mut second_ys = Vec::new();
    for item in &tree.pages[0].items {
        if item.tag == SemanticTag::Footnote
            && let DrawItem::TextRun {
                x,
                baseline_y,
                text,
                ..
            } = &item.item
        {
            assert!(
                *x > body_right_edge + 4.0,
                "sidenote text {text:?} should be in outer right margin (x={x}, body_right={body_right_edge})"
            );
            if text.contains("FirstNote") || text.contains("outer margin") {
                first_ys.push(*baseline_y);
            }
            if text.contains("SecondNote") || text.contains("underneath") {
                second_ys.push(*baseline_y);
            }
        }
    }
    assert!(!first_ys.is_empty(), "FirstNote sidenote must be rendered");
    assert!(
        !second_ys.is_empty(),
        "SecondNote sidenote must be rendered"
    );
    let first_max_y = first_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let second_min_y = second_ys.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(
        second_min_y > first_max_y + 4.0,
        "second sidenote (min_y={second_min_y}) must not collide with first (max_y={first_max_y})"
    );

    // 2. Narrow margins (48pt both sides): sidenote gracefully falls back to bottom footnote area.
    let html_narrow = r#"<!doctype html>
<html lang="en">
<head><style>
  @page { size: 420pt 320pt; margin: 40pt; }
  p { font-size: 10pt; }
  .sn { float: sidenote; }
</style></head>
<body>
  <p>Body paragraph with narrow margins.<span class="sn">Fallback note text.</span></p>
</body></html>"#;
    let (tree_n, _) = render_html_to_pdf(html_narrow, &[], &fonts, &PdfOptions::default()).unwrap();
    let fallback_y = tree_n.pages[0]
        .items
        .iter()
        .filter_map(|it| match &it.item {
            DrawItem::TextRun {
                baseline_y, text, ..
            } if it.tag == SemanticTag::Footnote && text.contains("Fallback") => Some(*baseline_y),
            _ => None,
        })
        .next()
        .expect("narrow-margin sidenote must fall back to footnote area");
    assert!(
        fallback_y > 200.0,
        "fallback footnote should appear in bottom footnote area, got y={fallback_y}"
    );
}

#[test]
fn ws5_horizontal_optical_margins_hanging_punctuation() {
    let fonts = load_fonts();

    // 1. `hanging-punctuation: first` pulls leading opening quote left of x=0.
    let quote_span = InlineSpan::plain(
        "“Typography exists to honor content.”".to_owned(),
        12.0,
        false,
        false,
        ColorRgba::BLACK,
    );
    let normal = layout_inline_spans_with_policy(
        std::slice::from_ref(&quote_span),
        300.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            hanging_punctuation: HangingPunctuation::None,
            ..Default::default()
        },
        &fonts,
    );
    let optical_first = layout_inline_spans_with_policy(
        std::slice::from_ref(&quote_span),
        300.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            hanging_punctuation: HangingPunctuation::First,
            ..Default::default()
        },
        &fonts,
    );
    assert!(normal[0].runs[0].inline_offset_pt.abs() < 0.01);
    assert!(
        optical_first[0].runs[0].inline_offset_pt < -2.0,
        "hanging-punctuation: first should protrude opening quote left of 0, got {}",
        optical_first[0].runs[0].inline_offset_pt
    );

    // 2. `hanging-punctuation: allow-end` on flush-right text protrudes trailing period past max_w.
    let end_span = InlineSpan::plain(
        "Optical right alignment.".to_owned(),
        12.0,
        false,
        false,
        ColorRgba::BLACK,
    );
    let r_none = layout_inline_spans_with_policy(
        std::slice::from_ref(&end_span),
        220.0,
        InlineLayoutOptions {
            align: TextAlign::Right,
            align_last: TextAlignLast::Auto,
            line_height_override: None,
            first_line_indent_pt: 0.0,
        },
        HorizontalTextPolicy {
            hanging_punctuation: HangingPunctuation::None,
            ..Default::default()
        },
        &fonts,
    );
    let r_opt = layout_inline_spans_with_policy(
        std::slice::from_ref(&end_span),
        220.0,
        InlineLayoutOptions {
            align: TextAlign::Right,
            align_last: TextAlignLast::Auto,
            line_height_override: None,
            first_line_indent_pt: 0.0,
        },
        HorizontalTextPolicy {
            hanging_punctuation: HangingPunctuation::FirstAllowEnd,
            ..Default::default()
        },
        &fonts,
    );
    let end_none =
        r_none[0].runs.last().unwrap().inline_offset_pt + r_none[0].runs.last().unwrap().advance_pt;
    let end_opt =
        r_opt[0].runs.last().unwrap().inline_offset_pt + r_opt[0].runs.last().unwrap().advance_pt;
    assert!(
        end_opt > end_none + 1.0,
        "allow-end should protrude trailing period right of {end_none}, got {end_opt}"
    );
}

#[test]
fn ws5_heading_css_fidelity_horizontal_and_vertical() {
    let fonts = load_fonts();

    // 1. Horizontal heading honors custom CSS font-size (32pt), font-weight (400), border-bottom,
    //    and preserves inline styled spans (`<em>` with distinct color), while an h1 without
    //    `border-bottom` emits no hardcoded gray underline.
    let html_h = r#"<!doctype html>
<html lang="en">
<head><style>
  @page { size: A5; margin: 36pt; }
  h1.custom { font-size: 32pt; font-weight: 400; border-bottom: 2pt solid #c0392b; margin-top: 12pt; }
  h1.plain { font-size: 18pt; }
  h1.custom em { color: #0055aa; }
</style></head>
<body>
  <h1 class="custom">Custom <em>Styled</em> Title</h1>
  <h1 class="plain">No Unrequested Border</h1>
</body></html>"#;

    let (tree_h, pdf_h) = render_html_to_pdf(html_h, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(pdf_h.starts_with(b"%PDF-"));

    let mut saw_32pt = false;
    let mut saw_18pt = false;
    let mut saw_blue_em = false;
    let mut red_rules = 0usize;
    let mut gray_rules = 0usize;

    for item in &tree_h.pages[0].items {
        match &item.item {
            DrawItem::TextRun {
                font_size_pt,
                color,
                text,
                ..
            } if item.tag == SemanticTag::Heading(1) => {
                if (*font_size_pt - 32.0).abs() < 0.1 {
                    saw_32pt = true;
                }
                if (*font_size_pt - 18.0).abs() < 0.1 {
                    saw_18pt = true;
                }
                if text.contains("Styled") && color.to_rgba_fallback() == ColorRgba::rgb(0, 85, 170)
                {
                    saw_blue_em = true;
                }
            }
            DrawItem::Line {
                color, width_pt, ..
            } => {
                let c = color.to_rgba_fallback();
                if c == ColorRgba::rgb(192, 57, 43) && (*width_pt - 2.0).abs() < 0.1 {
                    red_rules += 1;
                } else if c == ColorRgba::rgb(180, 180, 180) {
                    gray_rules += 1;
                }
            }
            _ => {}
        }
    }
    assert!(
        saw_32pt,
        "h1.custom must render at CSS 32pt, not hardcoded 20pt"
    );
    assert!(saw_18pt, "h1.plain must render at CSS 18pt");
    assert!(
        saw_blue_em,
        "inline <em> inside h1 must preserve its CSS color"
    );
    assert_eq!(
        red_rules, 1,
        "h1.custom must draw its 2pt red border-bottom"
    );
    assert_eq!(
        gray_rules, 0,
        "h1.plain must not emit an unrequested hardcoded gray bottom rule"
    );

    // 2. Vertical heading honors custom font-size (24pt) and inline <ruby>.
    let html_v = r#"<!doctype html>
<html lang="ja">
<head><style>
  @page { size: 300pt 220pt; margin: 24pt; }
  html, body { writing-mode: vertical-rl; }
  h1 { font-size: 24pt; }
</style></head>
<body><h1><ruby>組版<rt>くみはん</rt></ruby>見出し</h1></body></html>"#;
    let (tree_v, pdf_v) = render_html_to_pdf(html_v, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(pdf_v.starts_with(b"%PDF-"));
    let has_24pt_base = tree_v.pages[0].items.iter().any(|it| {
        it.tag == SemanticTag::Heading(1)
            && matches!(&it.item, DrawItem::TextRun { font_size_pt, .. } if (*font_size_pt - 24.0).abs() < 0.1)
    });
    let has_heading_ruby = tree_v.pages[0].items.iter().any(|it| {
        it.tag == SemanticTag::Heading(1)
            && matches!(&it.item, DrawItem::TextRun { text, .. } if text.contains("くみはん"))
    });
    assert!(has_24pt_base, "vertical h1 must honor CSS 24pt font-size");
    assert!(has_heading_ruby, "vertical h1 must preserve inline <ruby>");
}
