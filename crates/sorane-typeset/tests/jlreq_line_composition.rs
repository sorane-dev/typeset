// SPDX-License-Identifier: MIT OR Apache-2.0

//! W3C JLREQ Core Line Composition (§3.1, §3.8) & Combining Kana Cluster integration tests.
//!
//! Verifies:
//! 1. Combining kana voiced/semi-voiced marks (`U+3099`, `U+309A`, e.g., `か\u{309A}`, `う\u{3099}`)
//!    stay atomic in `iter_ivs_clusters` and are never split across line breaks.
//! 2. Expanded JLREQ character classification (`JlreqDetailedClass`, `cl-04` divided punctuation,
//!    `cl-12`/`cl-13` prefix/postfix inseparability `¥100` / `20℃`, `(CommaPeriod, MiddleDot) = -0.50`,
//!    and preserved `('・', '」') = 0.0`).
//! 3. JLREQ §3.1.7 post-divided-punctuation spacing (`！？` -> `+1.0em` before ideographs/Western,
//!    `+0.5em` before opening bracket, `0.0` before closing/punctuation/whitespace including `U+3000`)
//!    in both horizontal and vertical layout.
//! 4. JLREQ §3.8.2–§3.8.3 push-in priority (追い込み優先): interior built-in punctuation spaces
//!    (`、`, `「`, `・`) compress proportionally (clamped to `>= 0.5em`) to pull in a kinsoku-bound
//!    closing mark instead of pushing out to a second line, in both horizontal and vertical layout.
//! 5. JLREQ §3.8.4 priority justification: Priority 1 (punctuation / autospace / middle-dot) gaps
//!    absorb slack up to `0.25em` before Priority 2 (ideograph/kana) gaps expand, in both horizontal
//!    and vertical layout.
//! 6. JLREQ §3.1.5 paragraph-start opening bracket alignment (`-sorane-paragraph-start-bracket:
//!    flush | half-width | full-width`) in both horizontal and vertical layout via CSS cascade and API.

use sorane_typeset::{
    font::{FontBundle, FontRole},
    inline::{
        ColorRgba, HorizontalTextPolicy, InlineLayoutOptions, InlineSpan,
        layout_inline_spans_with_policy,
    },
    ja::{
        JlreqDetailedClass, classify_jlreq_detailed, is_inseparable_pair, is_kinsoku_no_end,
        is_kinsoku_no_start, iter_ivs_clusters, jlreq_divided_punct_after_em,
        jlreq_interior_shrink_em, jlreq_justification_gap_tier, vertical_yakumono_kerning_em,
    },
    layout::{DrawItem, paginate_document},
    prepare_document,
    style::{
        HangingPunctuation, LineBreak, ParagraphStartBracket, TextAlign, TextAlignLast,
        TextOrientation, TextSpacingTrim,
    },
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

#[test]
fn combining_kana_marks_stay_atomic_in_clusters_and_layout() {
    // Bi-dakuten / handakuten sequences used in Ainu kana & linguistic notation: か゚, ゔ.
    let text = "か\u{309A}う\u{3099}あ";
    let clusters = iter_ivs_clusters(text);
    assert_eq!(clusters.len(), 3, "expected 3 atomic clusters");
    assert_eq!(clusters[0].base, 'か');
    assert_eq!(
        &text[clusters[0].byte_start..clusters[0].byte_end],
        "か\u{309A}"
    );
    assert_eq!(clusters[1].base, 'う');
    assert_eq!(
        &text[clusters[1].byte_start..clusters[1].byte_end],
        "う\u{3099}"
    );
    assert_eq!(clusters[2].base, 'あ');

    // Vertical layout in a tight 1.5em measure must never split the combining mark onto the next line.
    let fonts = load_ja_fonts();
    let v_lines = layout_vertical_items_with_policy(
        &[plain_v_item(text, 12.0)],
        18.0,
        VerticalTextPolicy {
            line_break: LineBreak::Strict,
            ..Default::default()
        },
        HangingPunctuation::None,
        1.5,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    for (idx, line) in v_lines.iter().enumerate() {
        let joined: String = line.runs.iter().map(|r| r.text.as_str()).collect();
        let first = joined.chars().next();
        assert!(
            !matches!(first, Some('\u{3099}' | '\u{309A}')),
            "vertical line {idx} started with orphaned combining kana mark: {joined:?}"
        );
    }
}

#[test]
fn jlreq_detailed_classes_inseparability_kerning_and_divided_punct_rules() {
    assert_eq!(
        classify_jlreq_detailed('「'),
        JlreqDetailedClass::OpeningBracket
    );
    assert_eq!(
        classify_jlreq_detailed('」'),
        JlreqDetailedClass::ClosingBracket
    );
    assert_eq!(
        classify_jlreq_detailed('！'),
        JlreqDetailedClass::DividedPunctuation
    );
    assert_eq!(
        classify_jlreq_detailed('‼'),
        JlreqDetailedClass::DividedPunctuation
    );
    assert_eq!(classify_jlreq_detailed('・'), JlreqDetailedClass::MiddleDot);
    assert_eq!(classify_jlreq_detailed('。'), JlreqDetailedClass::Period);
    assert_eq!(classify_jlreq_detailed('、'), JlreqDetailedClass::Comma);
    assert_eq!(
        classify_jlreq_detailed('―'),
        JlreqDetailedClass::Inseparable
    );
    assert_eq!(classify_jlreq_detailed('っ'), JlreqDetailedClass::SmallKana);
    assert_eq!(classify_jlreq_detailed('¥'), JlreqDetailedClass::Prefix);
    assert_eq!(classify_jlreq_detailed('℃'), JlreqDetailedClass::Postfix);
    assert_eq!(
        classify_jlreq_detailed('\u{3000}'),
        JlreqDetailedClass::IdeographicSpace
    );

    // Expanded cl-04 / cl-12 / cl-13 kinsoku & prefix/postfix inseparability.
    assert!(is_kinsoku_no_start('‼', LineBreak::Strict));
    assert!(is_kinsoku_no_start('℃', LineBreak::Strict));
    assert!(is_kinsoku_no_start('℉', LineBreak::Strict));
    assert!(is_kinsoku_no_end('¥'));
    assert!(is_kinsoku_no_end('€'));
    assert!(is_kinsoku_no_end('〒'));
    assert!(is_inseparable_pair('¥', '1'));
    assert!(is_inseparable_pair('￥', '5'));
    assert!(is_inseparable_pair('0', '℃'));
    assert!(is_inseparable_pair('5', '％'));

    // Kerning invariant: (CommaPeriod, MiddleDot) compresses by -0.50, while ('・', '」') stays 0.0.
    assert_eq!(vertical_yakumono_kerning_em('、', '・'), -0.50);
    assert_eq!(vertical_yakumono_kerning_em('。', '：'), -0.50);
    assert_eq!(vertical_yakumono_kerning_em('・', '」'), 0.0);

    // JLREQ §3.1.7 post-divided-punctuation spacing.
    assert_eq!(jlreq_divided_punct_after_em('！', 'す'), 1.0);
    assert_eq!(jlreq_divided_punct_after_em('？', 'A'), 1.0);
    assert_eq!(jlreq_divided_punct_after_em('！', '「'), 0.5);
    assert_eq!(jlreq_divided_punct_after_em('！', '」'), 0.0);
    assert_eq!(jlreq_divided_punct_after_em('！', '？'), 0.0);
    assert_eq!(jlreq_divided_punct_after_em('！', '\u{3000}'), 0.0);
    assert_eq!(jlreq_divided_punct_after_em('！', ' '), 0.0);

    // JLREQ §3.8.2–§3.8.3 interior shrink table never double-counts compressed pairs.
    assert_eq!(jlreq_interior_shrink_em('、', 'い'), (0.50, 0.0));
    assert_eq!(jlreq_interior_shrink_em('あ', '「'), (0.0, 0.50));
    assert_eq!(jlreq_interior_shrink_em('あ', '・'), (0.0, 0.25));
    assert_eq!(jlreq_interior_shrink_em('・', 'い'), (0.25, 0.0));
    assert_eq!(jlreq_interior_shrink_em('、', '「'), (0.0, 0.0));

    // JLREQ §3.8.4 justification tiers.
    assert_eq!(jlreq_justification_gap_tier('あ', '。'), 0);
    assert_eq!(jlreq_justification_gap_tier('「', 'あ'), 0);
    assert_eq!(jlreq_justification_gap_tier('、', 'あ'), 1);
    assert_eq!(jlreq_justification_gap_tier('あ', '「'), 1);
    assert_eq!(jlreq_justification_gap_tier('あ', 'A'), 1);
    assert_eq!(jlreq_justification_gap_tier('あ', 'い'), 2);
}

#[test]
fn jlreq_317_divided_punctuation_spacing_horizontal_and_vertical() {
    let fonts = load_ja_fonts();
    let h_policy = HorizontalTextPolicy {
        line_break: LineBreak::Strict,
        spacing_trim: TextSpacingTrim::Normal,
        ..Default::default()
    };
    let v_policy = VerticalTextPolicy {
        line_break: LineBreak::Strict,
        spacing_trim: TextSpacingTrim::Normal,
        ..Default::default()
    };

    // Horizontal: "あ！い" adds +1.0em after '！', while "あ！」" and "あ！　い" add 0 extra space.
    let h_ideograph = layout_inline_spans_with_policy(
        &[plain_h_span("あ！い", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    let h_closing = layout_inline_spans_with_policy(
        &[plain_h_span("あ！」", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    let h_fullwidth_sp = layout_inline_spans_with_policy(
        &[plain_h_span("あ！\u{3000}い", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    let h_open = layout_inline_spans_with_policy(
        &[plain_h_span("あ！「い", 12.0)],
        200.0,
        InlineLayoutOptions::default(),
        h_policy,
        &fonts,
    );
    assert!(
        (h_ideograph[0].inline_size_pt - 48.0).abs() < 0.5,
        "expected 3*12 + 12 = 48pt for 'あ！い', got {}",
        h_ideograph[0].inline_size_pt
    );
    assert!(
        (h_closing[0].inline_size_pt - 36.0).abs() < 0.5,
        "expected 3*12 = 36pt for 'あ！」' (no extra space before closing bracket), got {}",
        h_closing[0].inline_size_pt
    );
    assert!(
        (h_fullwidth_sp[0].inline_size_pt - 48.0).abs() < 0.5,
        "expected 4*12 = 48pt for 'あ！　い' (no double space after existing U+3000), got {}",
        h_fullwidth_sp[0].inline_size_pt
    );
    assert!(
        (h_open[0].inline_size_pt - 54.0).abs() < 0.5,
        "expected 4*12 + 6 = 54pt for 'あ！「い' (+0.5em before opening bracket), got {}",
        h_open[0].inline_size_pt
    );

    // Vertical parity.
    let v_ideograph = layout_vertical_items_with_policy(
        &[plain_v_item("あ！い", 12.0)],
        200.0,
        v_policy,
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    let v_closing = layout_vertical_items_with_policy(
        &[plain_v_item("あ！」", 12.0)],
        200.0,
        v_policy,
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    let v_fullwidth_sp = layout_vertical_items_with_policy(
        &[plain_v_item("あ！\u{3000}い", 12.0)],
        200.0,
        v_policy,
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert!(
        (v_ideograph[0].inline_size_pt - 48.0).abs() < 0.5,
        "vertical 'あ！い' should be ~48pt, got {}",
        v_ideograph[0].inline_size_pt
    );
    assert!(
        (v_closing[0].inline_size_pt - 36.0).abs() < 0.5,
        "vertical 'あ！」' should be ~36pt, got {}",
        v_closing[0].inline_size_pt
    );
    assert!(
        (v_fullwidth_sp[0].inline_size_pt - 48.0).abs() < 0.5,
        "vertical 'あ！　い' should be ~48pt, got {}",
        v_fullwidth_sp[0].inline_size_pt
    );
}

#[test]
fn jlreq_382_push_in_priority_recovers_interior_punctuation_horizontal_and_vertical() {
    let fonts = load_ja_fonts();
    // 9 fullwidth chars at 12pt = 108pt natural width.
    // Measure = 99pt (excess = 9pt = 0.75em, which exceeds the 0.5em trailing blank of '。' alone!).
    // With JLREQ §3.8.2–§3.8.3 push-in priority, the 3 interior commas contribute up to 18pt of
    // built-in blank, so Step 1 takes 6pt from '。' and Step 2 takes 1pt from each '、' (leaving
    // every comma at 11pt >= 6pt), keeping the whole sentence on 1 crisp line!
    let text = "あ、い、う、えお。";
    let h_lines = layout_inline_spans_with_policy(
        &[plain_h_span(text, 12.0)],
        99.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            line_break: LineBreak::Strict,
            spacing_trim: TextSpacingTrim::Normal,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(
        h_lines.len(),
        1,
        "horizontal JLREQ §3.8.2 push-in should pull '。' onto line 1 via interior commas"
    );
    assert!(
        h_lines[0].inline_size_pt <= 99.1,
        "horizontal pushed-in line must fit within 99pt measure, got {}",
        h_lines[0].inline_size_pt
    );
    for g in h_lines[0].runs.iter().flat_map(|r| &r.glyphs) {
        assert!(
            g.x_advance_pt >= 5.99,
            "no glyph may be crushed below 0.5em (6pt), got {}",
            g.x_advance_pt
        );
    }

    // Control: `text-spacing-trim: space-all` must NOT compress punctuation -> wraps to 2 lines.
    let h_space_all = layout_inline_spans_with_policy(
        &[plain_h_span(text, 12.0)],
        99.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            line_break: LineBreak::Strict,
            spacing_trim: TextSpacingTrim::SpaceAll,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(
        h_space_all.len(),
        2,
        "space-all must keep fullwidth punctuation and wrap to 2 lines"
    );

    // Vertical parity.
    let v_lines = layout_vertical_items_with_policy(
        &[plain_v_item(text, 12.0)],
        99.0,
        VerticalTextPolicy {
            line_break: LineBreak::Strict,
            spacing_trim: TextSpacingTrim::Normal,
            ..Default::default()
        },
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions::default(),
        &fonts,
    );
    assert_eq!(
        v_lines.len(),
        1,
        "vertical JLREQ §3.8.2 push-in should pull '。' onto column 1 via interior commas"
    );
    assert!(
        v_lines[0].inline_size_pt <= 99.1,
        "vertical pushed-in column must fit within 99pt measure, got {}",
        v_lines[0].inline_size_pt
    );
    for g in v_lines[0].runs.iter().flat_map(|r| &r.glyphs) {
        assert!(
            -g.y_advance_pt >= 5.99,
            "no vertical glyph may be crushed below 0.5em (6pt), got {}",
            -g.y_advance_pt
        );
    }
}

#[test]
fn jlreq_384_priority_justification_expands_punctuation_before_ideographs() {
    let fonts = load_ja_fonts();
    // 5 fullwidth chars at 12pt = 60pt; target = 62pt (slack = 2pt < 0.25em = 3pt cap!).
    // There is 1 Priority 1 gap (`、→い`) and 2 Priority 2 gaps (`い→う`, `う→え`).
    // Under JLREQ §3.8.4, ALL 2pt of slack must go to `、→い`, leaving `い→う` and `う→え` solid-set (12pt)!
    let text = "あ、いうえ";
    let h_lines = layout_inline_spans_with_policy(
        &[plain_h_span(text, 12.0)],
        62.0,
        InlineLayoutOptions {
            align: TextAlign::Justify,
            align_last: TextAlignLast::Justify,
            ..Default::default()
        },
        HorizontalTextPolicy {
            line_break: LineBreak::Strict,
            ..Default::default()
        },
        &fonts,
    );
    let h_adv: Vec<f32> = h_lines[0]
        .runs
        .iter()
        .flat_map(|r| &r.glyphs)
        .map(|g| g.x_advance_pt)
        .collect();
    assert_eq!(h_adv.len(), 5);
    assert!(
        (h_adv[1] - 14.0).abs() < 0.05,
        "horizontal Priority 1 gap after '、' should absorb all 2pt slack (14pt), got {h_adv:?}"
    );
    assert!(
        (h_adv[2] - 12.0).abs() < 0.05 && (h_adv[3] - 12.0).abs() < 0.05,
        "horizontal Priority 2 ideograph gaps should stay solid-set (12pt), got {h_adv:?}"
    );

    // Vertical parity (add 1 extra char to force wrap so column 0 is justified to 62pt).
    let v_lines = layout_vertical_items_with_policy(
        &[plain_v_item("あ、いうえお", 12.0)],
        62.0,
        VerticalTextPolicy {
            line_break: LineBreak::Strict,
            ..Default::default()
        },
        HangingPunctuation::None,
        1.6,
        VerticalLayoutOptions {
            justify: true,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(v_lines.len(), 2);
    let v_adv: Vec<f32> = v_lines[0]
        .runs
        .iter()
        .flat_map(|r| &r.glyphs)
        .map(|g| -g.y_advance_pt)
        .collect();
    assert_eq!(v_adv.len(), 5);
    assert!(
        (v_adv[1] - 14.0).abs() < 0.05,
        "vertical Priority 1 gap after '、' should absorb all 2pt slack (14pt), got {v_adv:?}"
    );
    assert!(
        (v_adv[2] - 12.0).abs() < 0.05 && (v_adv[3] - 12.0).abs() < 0.05,
        "vertical Priority 2 ideograph gaps should stay solid-set (12pt), got {v_adv:?}"
    );
}

#[test]
fn jlreq_315_paragraph_start_bracket_modes_horizontal_and_vertical() {
    let fonts = load_ja_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @page { size: 140mm 140mm; margin: 15mm; }
        body { font-size: 12pt; line-break: strict; }
        p { text-indent: 1em; margin: 0; }
        p.flush { -sorane-paragraph-start-bracket: flush; }
        p.half  { -sorane-paragraph-start-bracket: half-width; }
        p.full  { -sorane-paragraph-start-bracket: full-width; }
    </style></head><body>
        <p class="flush">「天付き」</p>
        <p class="half">「一字下げ半角」</p>
        <p class="full">「一字下げ全角」</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate");
    let mut xs = Vec::new();
    let mut first_advs = Vec::new();
    for item in &tree.pages[0].items {
        if let DrawItem::TextRun { x, glyphs, .. } = &item.item {
            xs.push(*x);
            first_advs.push(glyphs[0].x_advance_pt);
        }
    }
    assert_eq!(xs.len(), 3, "expected 3 horizontal paragraphs");
    // Flush suppresses the 12pt text-indent and half-width-trims '「' (6pt advance).
    assert!(
        (xs[1] - xs[0] - 12.0).abs() < 0.5,
        "half-width keeps 12pt text-indent relative to flush: xs={xs:?}"
    );
    assert!(
        (xs[2] - xs[1]).abs() < 0.5,
        "full-width keeps same 12pt text-indent as half-width: xs={xs:?}"
    );
    assert!(
        (first_advs[0] - 6.0).abs() < 0.5 && (first_advs[1] - 6.0).abs() < 0.5,
        "flush and half-width must trim '「' to 0.5em (6pt), got {first_advs:?}"
    );
    assert!(
        (first_advs[2] - 12.0).abs() < 0.5,
        "full-width must preserve full 1.0em (12pt) advance on '「', got {first_advs:?}"
    );

    // Vertical parity via layout_vertical_items_with_policy.
    let v_measure = |mode: ParagraphStartBracket| {
        let lines = layout_vertical_items_with_policy(
            &[plain_v_item("「会話文」", 12.0)],
            200.0,
            VerticalTextPolicy {
                line_break: LineBreak::Strict,
                paragraph_start_bracket: mode,
                ..Default::default()
            },
            HangingPunctuation::None,
            1.6,
            VerticalLayoutOptions {
                first_line_indent_pt: 12.0,
                ..Default::default()
            },
            &fonts,
        );
        let run = &lines[0].runs[0];
        (run.inline_offset_pt, -run.glyphs[0].y_advance_pt)
    };
    let (y_flush, adv_flush) = v_measure(ParagraphStartBracket::Flush);
    let (y_half, adv_half) = v_measure(ParagraphStartBracket::HalfWidth);
    let (y_full, adv_full) = v_measure(ParagraphStartBracket::FullWidth);
    assert!(y_flush.abs() < 0.1 && (adv_flush - 6.0).abs() < 0.5);
    assert!((y_half - 12.0).abs() < 0.1 && (adv_half - 6.0).abs() < 0.5);
    assert!((y_full - 12.0).abs() < 0.1 && (adv_full - 12.0).abs() < 0.5);
}
