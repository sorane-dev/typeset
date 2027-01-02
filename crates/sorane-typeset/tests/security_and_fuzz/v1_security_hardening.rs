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
        prepress: None,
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

#[test]
fn css_var_zero_output_dag_and_failing_nested_math_do_not_hang() {
    // Zero-output exponential DAG: --v0 -> var(--v1) var(--v1) ... -> --v24 = ""
    let mut dag = BTreeMap::new();
    for i in 0..24 {
        let next = i + 1;
        dag.insert(format!("--v{i}"), format!("var(--v{next}) var(--v{next})"));
    }
    dag.insert("--v24".to_owned(), String::new());
    let out = resolve_vars("var(--v0)", &dag);
    assert!(out.len() <= 16 * 1024);

    // Deeply nested failing min()/max() expressions must terminate cleanly.
    let mut nested = "bad".to_owned();
    for _ in 0..24 {
        nested = format!("min({nested}, {nested})");
    }
    assert!(eval_math_length_pt(&nested, 12.0, 12.0).is_none());

    // Internal --sorane-* smuggling must be ignored while public --sorane-* remains allowed.
    let doc = prepare_document(
        r#"<!doctype html><html style="--sorane-local-foo: 1; --sorane-quotes: 'X'; --sorane-characters-per-line: 40;"><p>hi</p></html>"#,
        &[],
    );
    let root_style = &doc.box_tree.get(doc.box_tree.root).style;
    assert!(
        !root_style
            .custom_properties
            .contains_key("--sorane-local-foo")
    );
    assert!(!root_style.custom_properties.contains_key("--sorane-quotes"));
    assert_eq!(
        root_style
            .custom_properties
            .get("--sorane-characters-per-line")
            .map(String::as_str),
        Some("40")
    );
}

#[test]
fn utf8_boundary_panics_are_eliminated() {
    // 1. `<q lang="日">` must not slice mid-UTF-8 in ComputedStyle::quotes().
    let doc = prepare_document(
        r#"<!doctype html><html><body><q lang="日">x</q></body></html>"#,
        &[],
    );
    assert!(!doc.box_tree.boxes.is_empty());

    // 2. Non-ASCII 3-byte hex color `#あ` must not panic.
    assert!(parse_css_paint_color("#あ").is_none());
    assert!(parse_css_paint_color("#ああ").is_none());

    // 3. EPUB CSS sanitizer must not slice mid-UTF-8 on `:host` + CJK or `@日本語`.
    let html = r#"<!doctype html><html lang="ja"><head><style>
        @日本語 { color: red; }
        @layer 日本語 { p { color: black; } }
        :host, a:日本語 { color: blue; }
    </style></head><body><p>本文</p></body></html>"#;
    let epub = sorane_typeset::epub::render_html_to_epub(
        html,
        &[],
        &sorane_typeset::epub::EpubOptions::default(),
    );
    assert!(epub.is_ok(), "EPUB CSS UTF-8 test failed: {epub:?}");
}

#[test]
fn epub_active_content_xss_svg_comment_and_validation_hardening() {
    use base64::Engine as _;
    use sorane_typeset::epub::{EpubAsset, EpubOptions, render_html_to_epub};

    let malicious_svg = concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)">"#,
        r#"<script>alert(2)</script>"#,
        r#"<foreignObject><iframe src="https://evil.test"></iframe></foreignObject>"#,
        r#"<a xlink:href="javascript:alert(3)"><rect width="10" height="10"/></a>"#,
        r#"</svg>"#
    );
    let svg_b64 = base64::engine::general_purpose::STANDARD.encode(malicious_svg.as_bytes());
    let html = format!(
        concat!(
            r#"<!doctype html><html lang="en"><head><style>"#,
            r#"@import url("https://evil.test/steal.css");"#,
            r#"p {{ background-image: url("https://evil.test/bg.png"); color: #111; }}"#,
            r#"</style></head><body>"#,
            r#"<h1>Audit</h1>"#,
            r#"<!-- --- evil -- comment --- -->"#,
            r#"<p onclick="alert(1)" style="background:url(javascript:alert(1));behavior:url(x.htc);color:red">safe</p>"#,
            r#"<a href="java&#x09;script:alert(1)">link</a>"#,
            r#"<iframe src="https://evil.test"></iframe>"#,
            r#"<img src="data:image/svg+xml;base64,{svg_b64}" alt="img">"#,
            r#"<img src="data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==" alt="bad">"#,
            r#"{malicious_svg}"#,
            r#"</body></html>"#
        ),
        svg_b64 = svg_b64,
        malicious_svg = malicious_svg,
    );

    let mut opts = EpubOptions::default();
    opts.cover_image = Some(EpubAsset::new(
        "./images/cover.svg",
        "image/svg+xml",
        malicious_svg.as_bytes().to_vec(),
    ));
    let epub_bytes = render_html_to_epub(&html, &[], &opts).expect("EPUB render should succeed");
    assert_eq!(&epub_bytes[0..4], b"PK\x03\x04");

    // Verify no active/dangerous payloads survived anywhere in stored/deflated entries.
    // Scan uncompressed strings in ZIP entries by inflating via miniz_oxide.
    let mut pos = 0usize;
    let mut checked_xml_entries = 0usize;
    while pos + 30 <= epub_bytes.len() && &epub_bytes[pos..pos + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes([epub_bytes[pos + 8], epub_bytes[pos + 9]]);
        let comp_len = u32::from_le_bytes([
            epub_bytes[pos + 18],
            epub_bytes[pos + 19],
            epub_bytes[pos + 20],
            epub_bytes[pos + 21],
        ]) as usize;
        let name_len = u16::from_le_bytes([epub_bytes[pos + 26], epub_bytes[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([epub_bytes[pos + 28], epub_bytes[pos + 29]]) as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let name = std::str::from_utf8(&epub_bytes[name_start..name_start + name_len]).unwrap();
        let raw_data = &epub_bytes[data_start..data_start + comp_len];
        let payload = if method == 8 {
            miniz_oxide::inflate::decompress_to_vec(raw_data).unwrap()
        } else {
            raw_data.to_vec()
        };
        if name.ends_with(".xhtml") || name.ends_with(".svg") || name.ends_with(".css") {
            let text = std::str::from_utf8(&payload).unwrap();
            let low = text.to_ascii_lowercase();
            assert!(
                !low.contains("<script"),
                "script leaked into {name}: {text}"
            );
            assert!(
                !low.contains("<iframe"),
                "iframe leaked into {name}: {text}"
            );
            assert!(
                !low.contains("foreignobject"),
                "foreignObject leaked into {name}: {text}"
            );
            assert!(
                !low.contains("onload="),
                "onload leaked into {name}: {text}"
            );
            assert!(
                !low.contains("onclick="),
                "onclick leaked into {name}: {text}"
            );
            assert!(
                !low.contains("javascript:"),
                "javascript: leaked into {name}: {text}"
            );
            assert!(
                !low.contains("evil.test"),
                "remote evil.test URL leaked into {name}: {text}"
            );
            assert!(
                !low.contains("data:text/html"),
                "data:text/html leaked into {name}: {text}"
            );
            checked_xml_entries += 1;
        }
        pos = data_start + comp_len;
    }
    assert!(checked_xml_entries >= 4);

    // Invalid calendar timestamp in dcterms:modified must be rejected.
    let mut bad_time_opts = EpubOptions::default();
    bad_time_opts.modified = Some("2026-99-99T99:99:99Z".to_owned());
    assert!(render_html_to_epub("<p>x</p>", &[], &bad_time_opts).is_err());

    // Disallowed cover_media_type in WASM EPUB options JSON must be rejected.
    assert!(
        sorane_typeset::wasm::parse_epub_options_json(Some(
            r#"{"cover_image_base64":"AAAA","cover_media_type":"text/html"}"#
        ))
        .is_err()
    );
}

#[test]
fn css_import_rejects_non_css_local_files() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sorane-css-import-sec-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".env"), "SECRET_TOKEN=super_secret_12345\n").unwrap();
    std::fs::write(dir.join("ok.css"), "h1 { color: green; }\n").unwrap();
    let main_css = dir.join("main.css");
    std::fs::write(
        &main_css,
        "@import \".env\";\n@import \"ok.css\";\np { color: black; }\n",
    )
    .unwrap();

    let resolved = sorane_typeset::webpub::resolve_css_imports_from_file(&main_css, &dir).unwrap();
    assert!(!resolved.contains("SECRET_TOKEN"));
    assert!(resolved.contains("h1 { color: green; }"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn font_woff1_directory_spoofing_and_ttc_num_fonts_are_rejected() {
    let mut bundle = FontBundle::new();

    // 1. WOFF1 with small totalSfntSize (100) but huge origLength table entry -> rejected.
    let mut bad_woff1 = vec![0u8; 44 + 20];
    bad_woff1[0..4].copy_from_slice(b"wOFF");
    bad_woff1[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    let woff1_len = bad_woff1.len() as u32;
    bad_woff1[8..12].copy_from_slice(&woff1_len.to_be_bytes());
    bad_woff1[12..14].copy_from_slice(&1u16.to_be_bytes()); // numTables = 1
    bad_woff1[16..20].copy_from_slice(&100u32.to_be_bytes()); // claimed totalSfntSize
    // Table entry: tag="head", offset=64, compLen=10, origLen=100_000_000
    bad_woff1[44..48].copy_from_slice(b"head");
    bad_woff1[48..52].copy_from_slice(&64u32.to_be_bytes());
    bad_woff1[52..56].copy_from_slice(&10u32.to_be_bytes());
    bad_woff1[56..60].copy_from_slice(&100_000_000u32.to_be_bytes());
    assert!(bundle.add_font(FontRole::Regular, bad_woff1, 0).is_err());

    // 2. TTC header claiming 1,000,000 faces -> rejected cleanly.
    let mut bad_ttc = vec![0u8; 64];
    bad_ttc[0..4].copy_from_slice(b"ttcf");
    bad_ttc[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    bad_ttc[8..12].copy_from_slice(&1_000_000u32.to_be_bytes());
    assert!(
        bundle
            .add_font_collection(FontRole::Regular, bad_ttc)
            .is_err()
    );
}

#[test]
fn svgz_use_billion_laughs_and_raster_bomb_are_blocked() {
    use base64::Engine as _;
    let fonts = test_fonts();
    if fonts.is_empty() {
        return;
    }

    // 1. Gzip-compressed SVGZ data URI must be rejected cleanly.
    let fake_svgz_b64 = base64::engine::general_purpose::STANDARD.encode([0x1f, 0x8b, 0x08, 0x00]);
    // 2. 100,000 x 100,000 PNG decompression bomb header.
    let mut bomb_png = vec![0u8; 33];
    bomb_png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    bomb_png[8..12].copy_from_slice(&13u32.to_be_bytes());
    bomb_png[12..16].copy_from_slice(b"IHDR");
    bomb_png[16..20].copy_from_slice(&100_000u32.to_be_bytes());
    bomb_png[20..24].copy_from_slice(&100_000u32.to_be_bytes());
    let bomb_png_b64 = base64::engine::general_purpose::STANDARD.encode(&bomb_png);

    // 3. SVG <use> billion laughs (2^20 = 1,048,576 expanded nodes).
    let mut use_svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><g id="g0"><rect width="1" height="1"/></g>"#,
    );
    for i in 1..=20 {
        let prev = i - 1;
        use_svg.push_str(&format!(
            r##"<g id="g{i}"><use href="#g{prev}"/><use href="#g{prev}"/></g>"##
        ));
    }
    use_svg.push_str(r##"</defs><use href="#g20"/></svg>"##);

    // 4. SVG comment containing fake <foreignObject> tag.
    let comment_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="20"><!-- <foreignObject> --><rect width="60" height="20" fill="blue"/></svg>"#;

    let html = format!(
        r#"<!doctype html><html><body>
            <img src="data:image/svg+xml;base64,{fake_svgz_b64}" alt="svgz">
            <img src="data:image/png;base64,{bomb_png_b64}" alt="bomb">
            {use_svg}
            {comment_svg}
            <p>ok</p>
        </body></html>"#
    );
    let res = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default());
    #[cfg(feature = "svg")]
    assert!(res.is_ok(), "SVG/raster bomb handling failed: {res:?}");
    #[cfg(not(feature = "svg"))]
    {
        // Compact builds reject SVG before the remainder of the page is drawn.
        // Keep the raster assertion independent of that feature boundary.
        assert!(
            matches!(res, Err(sorane_typeset::TypesetError::SvgDecode(message))
            if message.contains("requires the `svg` feature"))
        );
        let raster =
            format!(r#"<img src="data:image/png;base64,{bomb_png_b64}" alt="bomb"><p>ok</p>"#);
        let res = render_html_to_pdf(&raster, &[], &fonts, &PdfOptions::default());
        assert!(res.is_ok(), "raster handling failed: {res:?}");
    }
}

#[test]
fn pdf_x4_non_ascii_lang_untagged_and_attachment_validation() {
    use sorane_typeset::pdf::{PdfAttachment, PdfMetadata, PdfStandard, render_pdf_with_metadata};
    let fonts = test_fonts();
    if fonts.is_empty() {
        return;
    }

    // Minimal valid 128-byte CMYK ICC profile header.
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");

    let opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        tagged: false,
        lang: Some("日本語".to_owned()),
        cmyk_profile: Some(icc),
        ..PdfOptions::default()
    };

    let html = r#"<!doctype html><html lang="日本語"><body><p>PDF/X-4 test</p></body></html>"#;
    let (_tree, pdf) = render_html_to_pdf(html, &[], &fonts, &opts)
        .expect("PDF/X-4 with non-ASCII lang and tagged=false must succeed");
    assert!(pdf.starts_with(b"%PDF-1.6"));
    assert!(
        pdf.windows(b"/OutputIntents".len())
            .any(|w| w == b"/OutputIntents")
    );
    assert!(
        pdf.windows(b"/GTS_PDFXVersion".len())
            .any(|w| w == b"/GTS_PDFXVersion")
    );

    // Invalid CMYK profile (wrong signature) must be rejected.
    let bad_icc_opts = PdfOptions {
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(vec![0u8; 128]),
        ..PdfOptions::default()
    };
    assert!(render_html_to_pdf("<p>x</p>", &[], &fonts, &bad_icc_opts).is_err());

    // Disallowed attachment filename (traversal & BiDi override) must be rejected.
    let doc = prepare_document("<p>x</p>", &[]);
    let tree = sorane_typeset::layout::paginate_document(&doc, &fonts).unwrap();
    let bad_meta1 = PdfMetadata::default().with_attachment(PdfAttachment::new(
        "../evil.txt",
        "text/plain",
        b"x".to_vec(),
    ));
    assert!(render_pdf_with_metadata(&tree, &fonts, &PdfOptions::default(), &bad_meta1).is_err());

    let bad_meta2 = PdfMetadata::default().with_attachment(PdfAttachment::new(
        "doc\u{202E}txt.exe",
        "text/plain",
        b"x".to_vec(),
    ));
    assert!(render_pdf_with_metadata(&tree, &fonts, &PdfOptions::default(), &bad_meta2).is_err());
}

#[test]
fn mathml_extreme_attrs_and_opentype_math_coverage_hardening() {
    use sorane_typeset::math::opentype::{MathKernTable, OpenTypeMathTable};
    let fonts = test_fonts();
    if !fonts.is_empty() {
        let html = r#"<!doctype html><html><body>
            <math>
                <msup>
                    <mtable columnspacing="-100em" rowspacing="-100em">
                        <mtr><mtd><mi>x</mi></mtd><mtd><mi>y</mi></mtd></mtr>
                    </mtable>
                    <mn>2</mn>
                </msup>
                <mstyle scriptlevel="--128"><mi>z</mi></mstyle>
                <mspace width="1e38em" height="1e38em"/>
                <mfrac linethickness="1e38em"><mi>a</mi><mi>b</mi></mfrac>
            </math>
        </body></html>"#;
        let res = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default());
        assert!(res.is_ok(), "extreme MathML attributes failed: {res:?}");
    }

    // Mismatched MathKernTable vector lengths must not panic.
    let bad_kern = MathKernTable {
        correction_heights_em: vec![0.5, 1.0, 2.0],
        kern_values_em: vec![-0.1],
    };
    let _ = bad_kern.evaluate(0.8);

    // Crafted OpenType MATH table with 4,096 overlapping Format-2 Coverage ranges must finish fast.
    let mut math_tbl = vec![0u8; 10 + 214 + 8 + 4 + 4 + 4096 * 6];
    math_tbl[0..2].copy_from_slice(&1u16.to_be_bytes()); // major 1
    math_tbl[2..4].copy_from_slice(&0u16.to_be_bytes()); // minor 0
    math_tbl[4..6].copy_from_slice(&10u16.to_be_bytes()); // constants offset
    let glyph_info_off = 10 + 214;
    math_tbl[6..8].copy_from_slice(&(glyph_info_off as u16).to_be_bytes());
    // MathGlyphInfo: italicsCorrectionOffset = 8
    math_tbl[glyph_info_off..glyph_info_off + 2].copy_from_slice(&8u16.to_be_bytes());
    let ital_off = glyph_info_off + 8;
    // MathItalicsCorrectionInfo: coverageOffset = 4, count = 4096
    math_tbl[ital_off..ital_off + 2].copy_from_slice(&4u16.to_be_bytes());
    math_tbl[ital_off + 2..ital_off + 4].copy_from_slice(&4096u16.to_be_bytes());
    let cov_off = ital_off + 4;
    // Coverage Format 2: rangeCount = 4096, each start=0, end=4095, startCov=0
    math_tbl[cov_off..cov_off + 2].copy_from_slice(&2u16.to_be_bytes());
    math_tbl[cov_off + 2..cov_off + 4].copy_from_slice(&4096u16.to_be_bytes());
    for i in 0..4096 {
        let rec = cov_off + 4 + i * 6;
        math_tbl[rec..rec + 2].copy_from_slice(&0u16.to_be_bytes());
        math_tbl[rec + 2..rec + 4].copy_from_slice(&4095u16.to_be_bytes());
        math_tbl[rec + 4..rec + 6].copy_from_slice(&0u16.to_be_bytes());
    }
    let parsed = OpenTypeMathTable::parse(&math_tbl, 1000.0);
    assert!(parsed.is_some());
    assert!(OpenTypeMathTable::parse(&math_tbl, f32::NAN).is_none());
}

#[test]
fn layout_dos_and_panic_regressions() {
    use sorane_typeset::linebreak::{BreakItem, BreakParams, GlueTier, solve_knuth_plass};
    let fonts = test_fonts();
    if !fonts.is_empty() {
        // 1. Nested column-fill: balance + column-span: all, dashed huge height, huge colspan/rowspan,
        //    sibling leader(), narrow fixed page, soft-hyphen storm.
        let mut big_table = String::from("<table>");
        for _ in 0..50 {
            big_table.push_str(r#"<tr><td colspan="256" rowspan="1024">x</td></tr>"#);
        }
        big_table.push_str("</table>");

        let shy_storm = format!("word{}", "\u{00AD}".repeat(2000));
        let html = format!(
            r#"<!doctype html><html><head><style>
                @page {{ size: 40pt 40pt; margin: 2pt; }}
                .bal {{ column-count: 2; column-fill: balance; }}
                .span {{ column-span: all; }}
                .dash {{ border-left: 1pt dashed black; height: 1e38pt; }}
                .lead::after {{ content: leader('.') leader('.') " 1"; }}
                .fix {{ position: fixed; top: 0; left: 0; }}
                .pretty {{ text-wrap: pretty; hyphens: manual; }}
            </style></head><body>
                <div class="bal"><div class="span"><div class="bal"><div class="span"><div class="bal"><p>nested</p></div></div></div></div></div>
                <div class="dash">d</div>
                <p class="lead">TOC</p>
                <div class="fix">fixed</div>
                <p class="pretty">{shy_storm}</p>
                {big_table}
            </body></html>"#
        );
        let res = render_html_to_pdf(&html, &[], &fonts, &PdfOptions::default());
        assert!(res.is_ok(), "layout DoS/panic regression failed: {res:?}");
    }

    // 2. Knuth-Plass zero-width items + consecutive glue/penalties must not panic or hang.
    let mut kp_items = Vec::new();
    for _ in 0..1000 {
        kp_items.push(BreakItem::r#box(0.0));
        kp_items.push(BreakItem::glue(0.0, 1.0, 0.0, GlueTier::WordSpace));
        kp_items.push(BreakItem::penalty(0.0, 0, false));
    }
    kp_items.extend(BreakItem::paragraph_end_items());
    let _ = solve_knuth_plass(&kp_items, |_| 6400, &BreakParams::default());
}

#[test]
fn wasm_text_input_limits_and_css_parser_caps() {
    use sorane_typeset::{
        css::{MAX_PAGE_RULES, MAX_STYLESHEET_RULES, parse_stylesheet},
        wasm::{MAX_WASM_CSS_BYTES, MAX_WASM_HTML_BYTES, validate_wasm_text_inputs},
    };

    assert!(validate_wasm_text_inputs("<p>ok</p>", Some("p { color: #000; }")).is_ok());

    let huge_css = " ".repeat(MAX_WASM_CSS_BYTES + 1);
    assert!(validate_wasm_text_inputs("<p>ok</p>", Some(&huge_css)).is_err());

    let huge_html = "a".repeat(MAX_WASM_HTML_BYTES + 1);
    assert!(validate_wasm_text_inputs(&huge_html, None).is_err());

    // Excess declarations in a single rule are bounded.
    let many_decls = format!("p {{ {} }}", "color: #000;".repeat(2_500));
    let sheet = parse_stylesheet(&many_decls);
    assert_eq!(sheet.style_rules.len(), 1);
    assert_eq!(sheet.style_rules[0].declarations.len(), 2_048);

    // Excess @page rules are bounded.
    let many_pages = "@page { margin: 10mm; }".repeat(MAX_PAGE_RULES + 64);
    let page_sheet = parse_stylesheet(&many_pages);
    assert_eq!(page_sheet.page_rules.len(), MAX_PAGE_RULES);

    // Stylesheet::merge also respects MAX_STYLESHEET_RULES.
    let chunk_css = "p{color:#000}".repeat(20_000);
    let chunk = parse_stylesheet(&chunk_css);
    let mut merged = sorane_typeset::css::Stylesheet::default();
    for _ in 0..4 {
        merged.merge(chunk.clone());
    }
    assert_eq!(merged.style_rules.len(), MAX_STYLESHEET_RULES);
}
