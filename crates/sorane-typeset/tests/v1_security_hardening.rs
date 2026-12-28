// SPDX-License-Identifier: MIT OR Apache-2.0

//! v1.0.0 pre-release security hardening regression tests.

use std::collections::BTreeMap;

use sorane_typeset::{
    counter_style::CounterStyleRegistry,
    css::{
        parse_stylesheet,
        selector::{matches_selector, parse_selector_list},
        values::{eval_math_length_pt, resolve_vars},
    },
    dom::parse_html,
    font::{FontBundle, FontRole},
    inline::parse_css_paint_color,
    pdf::PdfOptions,
    prepare_document, render_html_to_pdf,
    webpub::{WebPubLink, WebPubManifest, combine_webpub_chapters, inline_local_images_in_html},
};

fn test_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let path = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
    if let Ok(bytes) = std::fs::read(path) {
        let _ = bundle.add_font(FontRole::Regular, bytes, 0);
    }
    bundle
}

#[test]
fn css_var_billion_laughs_and_cycles_are_bounded() {
    let mut props = BTreeMap::new();
    props.insert(
        "--a".to_owned(),
        "var(--a) var(--a) var(--a) var(--a)".to_owned(),
    );
    let out = resolve_vars("var(--a)", &props);
    assert!(out.len() <= 16 * 1024);

    // Acyclic DAG exponential blowup: --v0 -> 4x --v1 -> ... -> 4x --v14
    let mut dag = BTreeMap::new();
    for i in 0..14 {
        let next = i + 1;
        dag.insert(
            format!("--v{i}"),
            format!("var(--v{next}) var(--v{next}) var(--v{next}) var(--v{next})"),
        );
    }
    dag.insert("--v14".to_owned(), "0123456789abcdef".to_owned());
    let dag_out = resolve_vars("var(--v0)", &dag);
    assert!(dag_out.len() <= 16 * 1024);
}

#[test]
fn nth_child_extreme_an_plus_b_does_not_panic() {
    let dom = parse_html("<ul><li>a</li><li>b</li></ul>");
    let list = parse_selector_list("li:nth-child(-1n-2147483647), li:nth-child(-1n+2147483647)");
    for i in 0..dom.nodes.len() {
        let id = sorane_typeset::dom::NodeId(i);
        for sel in &list.0 {
            let _ = matches_selector(&dom, id, sel);
        }
    }
}

#[test]
fn deeply_nested_css_rules_selectors_math_and_spot_colors_do_not_overflow_stack() {
    let mut nested_media = String::new();
    for _ in 0..500 {
        nested_media.push_str("@media print { ");
    }
    nested_media.push_str("p { color: red; }");
    for _ in 0..500 {
        nested_media.push_str(" }");
    }
    let _ = parse_stylesheet(&nested_media);

    let mut nested_not = String::from("p");
    for _ in 0..200 {
        nested_not.push_str(":not(div");
    }
    for _ in 0..200 {
        nested_not.push(')');
    }
    let _ = parse_selector_list(&nested_not);

    let mut nested_calc = String::new();
    for _ in 0..200 {
        nested_calc.push_str("calc(");
    }
    nested_calc.push_str("10pt");
    for _ in 0..200 {
        nested_calc.push(')');
    }
    assert!(eval_math_length_pt(&nested_calc, 12.0, 12.0).is_none());

    let mut nested_spot = String::new();
    for _ in 0..500 {
        nested_spot.push_str("spot(\"a\" 50% ");
    }
    nested_spot.push_str("red");
    for _ in 0..500 {
        nested_spot.push(')');
    }
    let _ = parse_css_paint_color(&nested_spot);
}

#[test]
fn zero_and_negative_font_size_clamps_and_huge_page_leader_do_not_panic_or_oom() {
    let fonts = test_fonts();
    if fonts.is_empty() {
        return;
    }
    let html = r#"<!doctype html><html><head><style>
        @page { size: 1e12pt 1e12pt; }
        .a { font-size: 0pt; text-decoration-thickness: 1pt; letter-spacing: 1pt; text-underline-offset: 1pt; }
        .b { font-size: -5pt; text-decoration-thickness: 2pt; letter-spacing: 2pt; text-underline-offset: 2pt; }
        .toc::after { content: leader('.') " 1"; }
        .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(1pt, 1fr)); }
    </style></head><body>
        <p class="a">zero</p>
        <p class="b">neg</p>
        <p class="toc">Chapter 1</p>
        <div class="grid"><div>x</div></div>
    </body></html>"#;
    let res = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default());
    assert!(res.is_ok(), "unexpected error: {res:?}");
}

#[test]
fn vertical_narrow_island_does_not_panic() {
    let fonts = test_fonts();
    if fonts.is_empty() {
        return;
    }
    let html = r#"<!doctype html><html style="writing-mode: vertical-rl;"><head><style>
        @page { size: 120pt 200pt; margin: 10pt; }
    </style></head><body><table><tr><td>narrow</td></tr></table></body></html>"#;
    let res = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default());
    assert!(res.is_ok(), "unexpected error: {res:?}");
}

#[test]
fn woff_and_woff2_decompression_bomb_headers_are_rejected() {
    let mut bundle = FontBundle::new();
    let mut fake_woff1 = vec![0u8; 44];
    fake_woff1[0..4].copy_from_slice(b"wOFF");
    // totalSfntSize = 2 GiB
    fake_woff1[16..20].copy_from_slice(&(2u32 * 1024 * 1024 * 1024).to_be_bytes());
    let err1 = bundle
        .add_font(FontRole::Regular, fake_woff1, 0)
        .unwrap_err();
    assert!(err1.to_string().contains("exceeds limit"));

    let mut fake_woff2 = vec![0u8; 48];
    fake_woff2[0..4].copy_from_slice(b"wOF2");
    fake_woff2[16..20].copy_from_slice(&(2u32 * 1024 * 1024 * 1024).to_be_bytes());
    let err2 = bundle
        .add_font(FontRole::Regular, fake_woff2, 0)
        .unwrap_err();
    assert!(err2.to_string().contains("exceeds limit"));
}

#[test]
fn webpub_href_rewriting_escapes_decoded_quotes_and_skips_comment_imgs() {
    let manifest = WebPubManifest {
        name: Some("Test".to_owned()),
        in_language: Some("en".to_owned()),
        reading_progression: None,
        reading_order: vec![WebPubLink {
            url: "ch1.html".to_owned(),
            name: Some("Ch 1".to_owned()),
            rel: Vec::new(),
            page_break_before: None,
        }],
        resources: Vec::new(),
    };
    let chapters = vec![(
        "ch1.html".to_owned(),
        r#"<body><a href="ch1.html#x%22%20onclick=%22alert(1)">link</a></body>"#.to_owned(),
    )];
    let (combined, _) = combine_webpub_chapters(&manifest, &chapters, &[]);
    assert!(
        !combined.contains(r#"onclick="alert(1)""#),
        "unescaped quote breakout in combined HTML: {combined}"
    );
    assert!(combined.contains("&quot;"));

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sorane-typeset-sec-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let svg_path = dir.join("a.svg");
    std::fs::write(&svg_path, "<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
    let html = r#"<!-- <img src="a.svg"> --><img src="a.svg">"#;
    let out = inline_local_images_in_html(html, &dir, &dir);
    assert!(out.starts_with(r#"<!-- <img src="a.svg"> -->"#));
    assert!(out.contains("data:image/svg+xml;base64,"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cyclic_counter_style_min_i32_does_not_panic() {
    let sheet = parse_stylesheet(r#"@counter-style cyc { system: cyclic; symbols: "A" "B"; }"#);
    let reg = CounterStyleRegistry::from_rules(&sheet.counter_styles);
    let _ = reg.format_representation(i32::MIN, Some("cyc"));
    let _ = prepare_document("<p>ok</p>", &[]);
}
