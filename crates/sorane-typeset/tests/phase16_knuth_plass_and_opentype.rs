// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 16 integration tests (v0.5.0):
//! - WS1: Deterministic charmap/IVS/shaping cache + [`ShapingSession`] parity & hit rate.
//! - WS2: OpenType `font-feature-settings`, `font-variant-*` cascade & precedence,
//!   `@font-face unicode-range` composite families, CSS Text 4 `text-spacing-trim` /
//!   `text-autospace`, and residual yakumono normalization (no double-kerning collision).
//! - WS3: Horizontal & vertical Knuth-Plass (`text-wrap: pretty`), balanced headings
//!   (`text-wrap: balance`), manual soft hyphens (`&shy;`), JLREQ kinsoku preservation,
//!   and byte-identical PDF determinism.

use std::fs;

use sorane_typeset::{
    css::parse_stylesheet,
    font::{
        FontBundle, FontRole, OpenTypeFeature, parse_font_feature_settings, parse_unicode_range,
    },
    inline::{
        ColorRgba, HorizontalTextPolicy, InlineLayoutOptions, InlineSpan,
        layout_inline_spans_with_policy,
    },
    layout::DrawItem,
    pdf::PdfOptions,
    prepare_document, render_html_to_pdf,
    style::{
        HangingPunctuation, LineBreak, TextAutospace, TextOrientation, TextSpacingTrim, TextWrap,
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
    if let Ok(serif) = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf") {
        bundle
            .add_named_font("DejaVu Serif", 400, false, serif, 0)
            .unwrap();
    }
    bundle
}

#[test]
fn ws1_shaping_cache_hits_and_session_bit_identical_parity() {
    let fonts = load_fonts();
    let fid = fonts.select_font_for_char('A', false, false).unwrap();

    // Cold shape vs warm shape at different sizes must hit the raw font-unit cache.
    let r1 = fonts.shape_run(fid, "Typography", 10.0);
    let r2 = fonts.shape_run(fid, "Typography", 10.0);
    let r3 = fonts.shape_run(fid, "Typography", 20.0);
    assert_eq!(r1, r2);
    assert!((r3.advance_pt - r1.advance_pt * 2.0).abs() < 0.001);

    let (hits, misses) = fonts.cache_stats();
    assert_eq!(misses, 1);
    assert_eq!(hits, 2);

    // ShapingSession must produce bit-identical runs on both cold and warm entries.
    let fresh = load_fonts();
    let mut session = fresh.shaping_session();
    let s1 = session.shape_run(fid, "Typography", 10.0);
    let s2 = session.shape_run(fid, "Typography", 20.0);
    assert_eq!(s1, r1);
    assert_eq!(s2, r3);

    // Vertical shaping parity across cached bundle and ShapingSession.
    let cjk = fonts.select_font_for_char('漢', false, false).unwrap();
    let v1 = fonts.shape_run_vertical(cjk, "縦書き組版", 12.0);
    let v2 = session.shape_run_vertical(cjk, "縦書き組版", 12.0);
    assert_eq!(v1, v2);
}

#[test]
fn ws2_opentype_features_cascade_precedence_and_ligatures() {
    let html = r#"<!doctype html>
    <html lang="en">
    <head><style>
      .var { font-variant-ligatures: common-ligatures; font-variant-numeric: tabular-nums slashed-zero; }
      .override { font-variant-ligatures: common-ligatures; font-feature-settings: "liga" 0, "tnum" 1; }
      .ja { font-variant-east-asian: jis04 proportional-width; }
    </style></head>
    <body>
      <p class="var">office 0123</p>
      <p class="override">office 0123</p>
      <p class="ja">葛飾区</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let find_p = |cls: &str| {
        doc.box_tree
            .iter()
            .find(|b| b.dom_node.is_some_and(|nid| doc.dom.has_class(nid, cls)))
            .expect("missing paragraph")
    };

    let var_feats = find_p("var").style.resolved_font_features();
    assert!(var_feats.contains(&OpenTypeFeature::new(*b"liga", 1)));
    assert!(var_feats.contains(&OpenTypeFeature::new(*b"tnum", 1)));
    assert!(var_feats.contains(&OpenTypeFeature::new(*b"zero", 1)));

    // Explicit font-feature-settings must win over font-variant-ligatures.
    let ov_feats = find_p("override").style.resolved_font_features();
    assert!(ov_feats.contains(&OpenTypeFeature::new(*b"liga", 0)));
    assert!(!ov_feats.contains(&OpenTypeFeature::new(*b"liga", 1)));
    assert!(ov_feats.contains(&OpenTypeFeature::new(*b"tnum", 1)));

    let ja_feats = find_p("ja").style.resolved_font_features();
    assert!(ja_feats.contains(&OpenTypeFeature::new(*b"jp04", 1)));
    assert!(ja_feats.contains(&OpenTypeFeature::new(*b"pwid", 1)));

    // Verify parser edge cases.
    let parsed = parse_font_feature_settings(r#""palt" on, 'liga' off, "ss01" 2, "palt" 0"#);
    assert!(parsed.contains(&OpenTypeFeature::new(*b"palt", 0)));
    assert!(parsed.contains(&OpenTypeFeature::new(*b"liga", 0)));
    assert!(parsed.contains(&OpenTypeFeature::new(*b"ss01", 2)));

    // Verify DejaVuSans `fi` ligature responds to `"liga" 1` vs `"liga" 0`.
    let fonts = load_fonts();
    let fid = fonts.select_font_for_char('f', false, false).unwrap();
    let with_liga =
        fonts.shape_run_with_features(fid, "fi", 12.0, &[OpenTypeFeature::new(*b"liga", 1)]);
    let no_liga =
        fonts.shape_run_with_features(fid, "fi", 12.0, &[OpenTypeFeature::new(*b"liga", 0)]);
    assert_eq!(
        no_liga.glyphs.len(),
        2,
        "\"liga\" 0 must emit separate f and i glyphs"
    );
    assert!(
        with_liga.glyphs.len() <= no_liga.glyphs.len(),
        "\"liga\" 1 must not emit more glyphs than \"liga\" 0"
    );
}

#[test]
fn ws2_font_face_unicode_range_selects_composite_faces() {
    assert_eq!(
        parse_unicode_range("U+0025-00FF, U+4??, u+26"),
        vec![(0x25, 0xFF), (0x400, 0x4FF), (0x26, 0x26)]
    );

    let base = load_fonts();
    let css = r#"
        @font-face {
            font-family: "HybridBook";
            src: local("DejaVu Serif");
            unicode-range: U+0000-00FF;
        }
        @font-face {
            font-family: "HybridBook";
            src: local("IPAGothic");
            unicode-range: U+3000-9FFF;
        }
    "#;
    let sheet = parse_stylesheet(css);
    let augmented = base.with_stylesheet_font_faces(&sheet);

    let latin_id = augmented
        .select_font_for_char_family('A', Some("HybridBook"), false, false, false)
        .unwrap();
    let cjk_id = augmented
        .select_font_for_char_family('漢', Some("HybridBook"), false, false, false)
        .unwrap();

    assert_ne!(
        latin_id, cjk_id,
        "unicode-range composite @font-face should route Latin and CJK to distinct faces"
    );
    assert!(
        augmented.faces()[latin_id.0].allows_char('A')
            && !augmented.faces()[latin_id.0].allows_char('漢')
    );
    assert!(
        augmented.faces()[cjk_id.0].allows_char('漢')
            && !augmented.faces()[cjk_id.0].allows_char('A')
    );
}

#[test]
fn ws2_text_autospace_and_text_spacing_trim_horizontal_and_vertical() {
    let fonts = load_fonts();
    let span = InlineSpan::plain(
        "漢字AB12漢字".to_owned(),
        10.0,
        false,
        false,
        ColorRgba::BLACK,
    );

    let measure_h = |autospace: TextAutospace| {
        let lines = layout_inline_spans_with_policy(
            std::slice::from_ref(&span),
            300.0,
            InlineLayoutOptions::default(),
            HorizontalTextPolicy {
                line_break: LineBreak::Strict,
                spacing_trim: TextSpacingTrim::Normal,
                autospace,
                text_wrap: TextWrap::Wrap,
                ..Default::default()
            },
            &fonts,
        );
        lines[0].inline_size_pt
    };

    let w_normal = measure_h(TextAutospace::Normal);
    let w_none = measure_h(TextAutospace::NoAutospace);
    let w_alpha = measure_h(TextAutospace::IdeographAlpha);
    let w_num = measure_h(TextAutospace::IdeographNumeric);

    assert!(
        w_normal > w_none + 3.5,
        "normal autospace ({w_normal}) should add ~0.5em over no-autospace ({w_none})"
    );
    assert!(
        w_alpha > w_none + 1.5 && w_alpha < w_normal - 1.5,
        "ideograph-alpha ({w_alpha}) should add only the letter gap"
    );
    assert!(
        w_num > w_none + 1.5 && w_num < w_normal - 1.5,
        "ideograph-numeric ({w_num}) should add only the digit gap"
    );

    // Vertical text-spacing-trim: space-all vs space-first vs normal on "「あ」「い」".
    let v_item = VerticalInlineItem::Text {
        text: "「あ」「い」".to_owned(),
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
    };
    let measure_v = |trim: TextSpacingTrim| {
        let lines = layout_vertical_items_with_policy(
            std::slice::from_ref(&v_item),
            300.0,
            VerticalTextPolicy {
                line_break: LineBreak::Strict,
                spacing_trim: trim,
                autospace: TextAutospace::Normal,
                text_wrap: TextWrap::Wrap,
                ..Default::default()
            },
            HangingPunctuation::None,
            1.7,
            VerticalLayoutOptions::default(),
            &fonts,
        );
        lines[0].inline_size_pt
    };
    let vh_normal = measure_v(TextSpacingTrim::Normal);
    let vh_space_first = measure_v(TextSpacingTrim::SpaceFirst);
    let vh_space_all = measure_v(TextSpacingTrim::SpaceAll);
    assert!(
        vh_normal < vh_space_first - 2.0,
        "space-first ({vh_space_first}) keeps line-start opening bracket fullwidth compared to normal ({vh_normal})"
    );
    assert!(
        vh_space_first < vh_space_all - 2.0,
        "space-all ({vh_space_all}) keeps consecutive punctuation fullwidth compared to space-first ({vh_space_first})"
    );
}

#[test]
fn ws3_horizontal_pretty_balance_and_soft_hyphen() {
    let fonts = load_fonts();

    // 1. text-wrap: balance evens out a 2-line heading while keeping line count == 2.
    let heading_text = "Pure Rust CSS Paged Media Typesetting Engine";
    let h_span = InlineSpan::plain(heading_text.to_owned(), 14.0, true, false, ColorRgba::BLACK);
    let greedy_h = layout_inline_spans_with_policy(
        std::slice::from_ref(&h_span),
        260.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Wrap,
            ..Default::default()
        },
        &fonts,
    );
    let balanced_h = layout_inline_spans_with_policy(
        &[h_span],
        260.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Balance,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(greedy_h.len(), 2);
    assert_eq!(balanced_h.len(), 2);
    let greedy_spread = (greedy_h[0].inline_size_pt - greedy_h[1].inline_size_pt).abs();
    let balanced_spread = (balanced_h[0].inline_size_pt - balanced_h[1].inline_size_pt).abs();
    assert!(
        balanced_spread < greedy_spread,
        "balanced spread ({balanced_spread:.1}pt) must be smaller than greedy ({greedy_spread:.1}pt)"
    );

    // 2. Soft hyphen (&shy;) emits '-' only when broken and vanishes when unbroken.
    let shy_word = "super\u{00AD}califragilistic";
    let shy_span = InlineSpan::plain(shy_word.to_owned(), 12.0, false, false, ColorRgba::BLACK);
    let unbroken = layout_inline_spans_with_policy(
        std::slice::from_ref(&shy_span),
        300.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Pretty,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(unbroken.len(), 1);
    let unbroken_text: String = unbroken[0].runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(unbroken_text, "supercalifragilistic");

    let broken = layout_inline_spans_with_policy(
        &[shy_span],
        95.0,
        InlineLayoutOptions::default(),
        HorizontalTextPolicy {
            text_wrap: TextWrap::Pretty,
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(broken.len(), 2);
    let line0_text: String = broken[0].runs.iter().map(|r| r.text.as_str()).collect();
    let line1_text: String = broken[1].runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(line0_text, "super-");
    assert_eq!(line1_text, "califragilistic");
}

#[test]
fn ws3_vertical_pretty_and_balance_preserve_kinsoku_and_determinism() {
    let fonts = load_fonts();

    let html = r#"<!doctype html>
    <html lang="ja">
    <head><style>
      @page { size: A5; margin: 18mm; }
      html { writing-mode: vertical-rl; line-break: strict; }
      h1 { text-wrap: balance; font-feature-settings: "vpal" 1; }
      p { text-wrap: pretty; text-align: justify; font-size: 10.5pt; line-height: 1.7; text-indent: 1em; }
    </style></head>
    <body>
      <h1>日本語組版エンジンにおける最適段落分割と約物調整</h1>
      <p>「これは縦書きの段落組版テストです。」日本語の商業出版では、行頭禁則や行末禁則を守りながら、段落全体で美しいアキのバランスを保つことが求められます。また、Rust 2026 や OpenType の機能と組み合わせても、文字の重なりや不自然な行末が生じないように制御します。</p>
    </body></html>"#;

    let (tree_a, pdf_a) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree_b, pdf_b) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        pdf_a, pdf_b,
        "vertical Knuth-Plass PDF must be byte-identical"
    );
    assert!(!tree_a.pages.is_empty());

    // Confirm no line starts with prohibited closing punctuation (`。`, `、`, `」`).
    for page in &tree_a.pages {
        let mut by_col: std::collections::BTreeMap<i32, Vec<(f32, &str)>> =
            std::collections::BTreeMap::new();
        for ti in &page.items {
            if let DrawItem::TextRun {
                x,
                baseline_y,
                text,
                ..
            } = &ti.item
            {
                by_col
                    .entry((*x * 10.0).round() as i32)
                    .or_default()
                    .push((*baseline_y, text.as_str()));
            }
        }
        for mut runs in by_col.into_values() {
            runs.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, first_text)) = runs.first()
                && let Some(ch) = first_text.chars().next()
            {
                assert!(
                    !matches!(ch, '。' | '、' | '」'),
                    "kinsoku violation: vertical line started with {ch:?} in {first_text:?}"
                );
            }
        }
    }
}

#[test]
fn ws3_end_to_end_horizontal_pretty_and_balance_pdf_determinism() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
    <html lang="en">
    <head><style>
      @page { size: A5; margin: 16mm; }
      body { font-size: 10pt; line-height: 1.45; }
      h1 { text-wrap: balance; font-feature-settings: "liga" 1, "kern" 1; }
      p { text-wrap: pretty; text-align: justify; font-variant-numeric: oldstyle-nums; }
      p.ja { text-wrap: pretty; line-break: strict; text-autospace: normal; }
    </style></head>
    <body>
      <h1>Optimal Paragraph Line Breaking in Pure Rust Typesetting</h1>
      <p>Knuth-Plass dynamic programming considers the entire paragraph simultaneously so word spacing stays harmonious across lines and awkward trailing orphan words are avoided whenever a clean alternative exists.</p>
      <p class="ja">「和欧混植」の段落でも Rust 2026 や OpenType の設定を尊重しながら、段落全体で自然な折り返しと約物詰め（残余アキ正規化）を実現します。</p>
    </body></html>"#;

    let (tree_a, pdf_a) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_tree_b, pdf_b) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(
        pdf_a, pdf_b,
        "horizontal Knuth-Plass PDF must be byte-identical"
    );
    assert!(pdf_a.starts_with(b"%PDF-"));
    assert!(!tree_a.pages.is_empty());

    // Verify shaping cache was actively utilized during layout.
    let (hits, misses) = fonts.cache_stats();
    assert!(
        hits > 0 && misses > 0,
        "expected active shaping cache usage (hits={hits}, misses={misses})"
    );
}
