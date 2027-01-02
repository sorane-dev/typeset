// SPDX-License-Identifier: MIT OR Apache-2.0

//! End-to-end parity tests verifying `sorane-typeset` renders every HTML/CSS/manifest
//! construct emitted by `sorane-mark` P0, P1, and P2.

use std::{collections::BTreeMap, fs, sync::Arc};

use hayro::hayro_syntax::{
    Pdf,
    object::{Array, Dict, Name, Object},
};
use sorane_typeset::{
    epub::{EpubOptions, render_html_to_epub},
    font::{FontBundle, FontRole},
    layout::{DrawItem, paginate_document},
    pdf::{PdfMetadata, PdfOptions, PdfStandard, PrepressOptions},
    prepare_document, render_html_to_pdf,
    style::FloatValue,
    webpub::{parse_webpub_manifest, render_webpub_chapters_to_pdf_with_prepress},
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
            FontRole::CjkFallback,
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        ),
    ] {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("read font {path}: {e}"));
        bundle
            .add_font(role, bytes, 0)
            .unwrap_or_else(|e| panic!("load font {path}: {e}"));
    }
    bundle
}

fn collect_struct_roles(obj: &Dict<'_>, out: &mut Vec<String>) {
    if let Some(s) = obj.get::<Name<'_>>(b"S") {
        out.push(String::from_utf8_lossy(s.as_ref()).into_owned());
    }
    if let Some(arr) = obj.get::<Array<'_>>(b"K") {
        for item in arr.iter::<Object<'_>>() {
            if let Object::Dict(child) = item {
                collect_struct_roles(&child, out);
            }
        }
    } else if let Some(child) = obj.get::<Dict<'_>>(b"K") {
        collect_struct_roles(&child, out);
    }
}

fn unpack_epub_entries(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut entries = BTreeMap::new();
    let mut off = 0usize;
    while off + 30 <= bytes.len() && &bytes[off..off + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes([bytes[off + 8], bytes[off + 9]]);
        let comp_size = u32::from_le_bytes([
            bytes[off + 18],
            bytes[off + 19],
            bytes[off + 20],
            bytes[off + 21],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[off + 26], bytes[off + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[off + 28], bytes[off + 29]]) as usize;
        let name_start = off + 30;
        let name_end = name_start + name_len;
        let name = String::from_utf8(bytes[name_start..name_end].to_vec()).expect("UTF-8 path");
        let data_start = name_end + extra_len;
        let data_end = data_start + comp_size;
        let raw_payload = &bytes[data_start..data_end];
        let decoded = match method {
            0 => raw_payload.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(raw_payload)
                .unwrap_or_else(|e| panic!("inflate {name}: {e:?}")),
            other => panic!("unsupported ZIP method {other} for {name}"),
        };
        entries.insert(name, decoded);
        off = data_end;
    }
    entries
}

#[test]
fn p0_equations_double_ruby_kanbun_typography_and_jlreq_settings() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
@page { size: A4; margin: 20mm; }
body {
  font-size: 10.5pt;
  line-height: 1.65;
  -sorane-gyodori: 2;
  -sorane-jidori: 6;
  -sorane-gyodori-trim: auto;
  -sorane-warichu-brackets: auto;
  -sorane-paragraph-start-bracket: half-width;
  -sorane-widow-chars: 2;
}
.sorane-equation { display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
.sorane-equation-body { flex: 1 1 auto; text-align: center; }
.sorane-equation-number { flex: 0 0 auto; }
.sorane-nobr { white-space: nowrap; }
.sorane-horizontal { writing-mode: horizontal-tb; }
.sorane-smallcaps { font-variant-caps: small-caps; }
.sorane-dropcap { float: left; font-size: 2.6em; line-height: 0.9; padding-inline-end: 0.12em; }
</style></head>
<body>
<div class="sorane-equation" id="eq:euler">
  <div class="sorane-equation-body"><math display="block"><msup><mi>e</mi><mrow><mi>i</mi><mi>π</mi></mrow></msup><mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math></div>
  <span class="sorane-equation-number">(1)</span>
</div>
<p><span class="sorane-dropcap">本</span>文には<ruby>親<rt>上</rt><rtc>下</rtc></ruby>および<span class="sorane-kaeriten">レ</span><span class="sorane-okurigana">ク</span><span class="sorane-tateten">―</span>と<span class="sorane-nobr">改行禁止</span>・<span class="sorane-smallcaps">SmallCaps</span>・<span class="sorane-horizontal">123</span>を含みます。</p>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate P0");
    assert!(!tree.pages.is_empty());

    // Find (1) text item and verify it sits near the right side of the page,
    // to the right of the math content.
    let page = &tree.pages[0];
    let mut num_x = None;
    let mut max_math_x = 0.0f32;
    for tagged in &page.items {
        if let DrawItem::TextRun {
            x,
            advance_pt,
            text,
            ..
        } = &tagged.item
        {
            if text.trim() == "(1)" {
                num_x = Some(*x);
            } else if text.contains('e') || text.contains('π') || text.contains('=') {
                max_math_x = max_math_x.max(*x + *advance_pt);
            }
        }
    }
    let eq_num_x = num_x.expect("equation number (1) must be laid out");
    assert!(
        eq_num_x >= max_math_x,
        "equation number (1) at x={eq_num_x} should be to the right of math end x={max_math_x}"
    );
    assert!(
        eq_num_x > page.size.width_pt * 0.6,
        "equation number (1) should be flush-right on page (x={eq_num_x}, page_w={})",
        page.size.width_pt
    );

    let (_tree, pdf_bytes) =
        render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-"));
}

#[test]
fn float_snap_block_parses_and_paginates_cleanly() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
@page { size: A5; margin: 15mm; }
.snap { float: snap-block; padding: 8pt; border: 1pt solid #333; }
.snap-fn { float: snap-block(2em, near); padding: 8pt; }
</style></head>
<body>
<div class="snap"><p>Top-snapped figure box.</p></div>
<div class="snap-fn"><p>Functional snap-block box.</p></div>
<p>Body paragraph following snapped floats.</p>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let saw_snap = doc
        .box_tree
        .boxes
        .iter()
        .filter(|node| node.style.float == FloatValue::SnapBlock)
        .count();
    assert!(
        saw_snap >= 2,
        "expected both .snap and .snap-fn to parse as FloatValue::SnapBlock, got {saw_snap}"
    );

    let tree = paginate_document(&doc, &fonts).expect("paginate snap-block");
    assert!(!tree.pages.is_empty());
}

#[test]
fn p1_academic_blocks_footnotes_table_caption_pdfua_and_figure() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
@page { size: A4; margin: 18mm; }
.footnote { float: footnote; font-size: 85%; }
.sorane-theorem { margin-block: 0.8em; padding: 0.6em 0.8em; border-inline-start: 3pt solid #7c3aed; break-inside: avoid; }
.sorane-theorem-header { font-weight: bold; }
.sorane-proof-header { font-style: italic; font-weight: bold; }
.sorane-qed { float: right; }
.sorane-epigraph { margin-block: 1em; margin-inline-start: auto; max-inline-size: 70%; text-align: end; }
table > caption { caption-side: top; text-align: start; font-weight: bold; }
</style></head>
<body>
<h1>Academic Chapter</h1>
<p>Lead paragraph<span class="footnote" role="doc-footnote">Inline paged footnote body.</span>.</p>
<figure class="sorane-epigraph">
  <blockquote><p>Simplicity is prerequisite for reliability.</p></blockquote>
  <figcaption>— Edsger W. Dijkstra</figcaption>
</figure>
<section class="sorane-theorem sorane-theorem" id="thm:main">
  <header class="sorane-theorem-header"><span class="sorane-theorem-badge">Theorem</span> <span class="sorane-theorem-id">main</span></header>
  <div class="sorane-theorem-body"><p>Statement of the main theorem.</p></div>
</section>
<section class="sorane-proof">
  <header class="sorane-proof-header">Proof</header>
  <div class="sorane-proof-body"><p>Direct proof body.</p><span class="sorane-qed" aria-hidden="true">□</span></div>
</section>
<figure id="fig:plot">
  <figcaption><strong>Figure 1</strong>: Trend <em>with</em> <math><msup><mi>x</mi><mn>2</mn></msup></math></figcaption>
</figure>
<table>
  <caption id="tbl:summary"><strong>Table 1</strong>: Summary metrics</caption>
  <thead><tr><th>Name</th><th>Value</th></tr></thead>
  <tbody><tr><td>Alpha</td><td>42</td></tr></tbody>
</table>
</body>
</html>"#;

    let opts = PdfOptions {
        standard: PdfStandard::PdfUa1,
        title: Some("P1 Parity Test".to_owned()),
        lang: Some("en".to_owned()),
        ..PdfOptions::default()
    };
    let (_tree, pdf_bytes) = render_html_to_pdf(html, &[], &fonts, &opts).expect("PDF/UA-1 render");
    let pdf = Pdf::new(Arc::new(pdf_bytes)).expect("parse PDF");
    let root: Dict<'_> = pdf
        .xref()
        .get(pdf.xref().root_id())
        .expect("PDF catalog root");
    let struct_tree: Dict<'_> = root.get(b"StructTreeRoot").expect("StructTreeRoot");
    let mut roles = Vec::new();
    collect_struct_roles(&struct_tree, &mut roles);
    assert!(
        roles.iter().any(|r| r == "Table"),
        "missing Table tag: {roles:?}"
    );
    assert!(
        roles.iter().any(|r| r == "Caption"),
        "missing Caption tag: {roles:?}"
    );
}

#[test]
fn p2_single_doc_matter_containers_and_roman_page_reset() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
@page { size: A5; margin: 16mm; @bottom-center { content: counter(page); } }
@page frontmatter { @bottom-center { content: counter(page, lower-roman); } }
section[data-matter="front"] { page: frontmatter; }
section[data-matter-start="main"] { counter-reset: page 1; }
section[data-matter-start="appendix"] { counter-reset: chapter; }
</style></head>
<body>
<section class="sorane-matter sorane-matter-front" data-matter="front" data-matter-start="front">
  <h1>Preface</h1>
  <p>Front matter text.</p>
</section>
<section class="sorane-matter sorane-matter-main" data-matter="main" data-matter-start="main">
  <h1>Chapter One</h1>
  <p>Main matter body.</p>
</section>
<section class="sorane-matter sorane-matter-appendix" data-matter="appendix" data-matter-start="appendix">
  <h1>Appendix A</h1>
  <p>Appendix body.</p>
</section>
<section class="sorane-matter sorane-matter-back" data-matter="back" data-matter-start="back">
  <h1>Colophon</h1>
  <p>Published 2027.</p>
</section>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate matter");
    assert!(tree.pages.len() >= 2, "expected multiple matter pages");
    assert_eq!(tree.pages[0].page_name.as_deref(), Some("frontmatter"));
    assert_eq!(tree.pages[1].display_page_number, 1);

    let (_tree, pdf_bytes) =
        render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).expect("pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-"));
}

#[test]
fn p2_webpub_sorane_prepress_propagation_and_epub_css_parity() {
    let fonts = load_fonts();

    // 1. Valid sorane:prepress propagates bleed/marks/marks_style/imposition.
    let manifest_json = r#"{
  "name": "Parity Book",
  "inLanguage": "ja",
  "readingProgression": "rtl",
  "readingOrder": [
    { "url": "01.html", "name": "Ch 1" },
    { "url": "02.html", "name": "Ch 2" },
    { "url": "03.html", "name": "Ch 3" },
    { "url": "04.html", "name": "Ch 4" }
  ],
  "sorane:prepress": {
    "bleed": "3mm",
    "marks": "crop cross",
    "marks_style": "japanese",
    "imposition": "booklet",
    "binding": "right",
    "signature_pages": 4,
    "collation_marks": true,
    "color_bars": true,
    "page_info": true,
    "pdf_standard": "default"
  }
}"#;
    let manifest = parse_webpub_manifest(manifest_json).expect("parse manifest");
    let chapters: Vec<(String, String)> = (1..=4)
        .map(|i| {
            (
                format!("0{i}.html"),
                format!("<html><body><h1>第{i}章</h1><p>本文 {i}</p></body></html>"),
            )
        })
        .collect();
    let (tree, pdf_bytes) = render_webpub_chapters_to_pdf_with_prepress(
        &manifest,
        &chapters,
        &["@page { size: A5; margin: 15mm; }"],
        &fonts,
        &PdfOptions::default(),
        &PdfMetadata::default(),
        &PrepressOptions::default(),
    )
    .expect("render webpub with prepress");
    assert_eq!(tree.pages.len(), 4);
    assert!(tree.pages[0].bleed_pt > 0.0, "expected bleed from manifest");
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_str.contains("/TrimBox"), "expected /TrimBox in PDF");
    assert!(pdf_str.contains("/BleedBox"), "expected /BleedBox in PDF");

    // 2. Hostile bleed/marks values in manifest are strictly dropped.
    let hostile_manifest = parse_webpub_manifest(
        r#"{
  "readingOrder": [{ "url": "01.html" }],
  "sorane:prepress": {
    "bleed": "3mm; background: url(evil)",
    "marks": "crop; content: 'xss'"
  }
}"#,
    )
    .expect("parse hostile manifest");
    assert_eq!(
        hostile_manifest.prepress.as_ref().unwrap().to_page_css(),
        None
    );

    // 3. Explicit caller overrides win over manifest defaults.
    let mut eff_prepress = PrepressOptions::default();
    eff_prepress.marks_style = Some(sorane_typeset::style::MarkStyle::Western);
    eff_prepress.overprint_black_text = false;
    let mut eff_pdf = PdfOptions {
        standard: PdfStandard::PdfA2b,
        ..PdfOptions::default()
    };
    let override_manifest = parse_webpub_manifest(
        r#"{
  "readingOrder": [{ "url": "01.html" }],
  "sorane:prepress": {
    "marks_style": "japanese",
    "overprint_black_text": true,
    "pdf_standard": "pdfx-4"
  }
}"#,
    )
    .expect("parse override manifest");
    override_manifest
        .prepress
        .as_ref()
        .unwrap()
        .apply_defaults(&mut eff_prepress, &mut eff_pdf);
    assert_eq!(
        eff_prepress.marks_style,
        Some(sorane_typeset::style::MarkStyle::Western)
    );
    assert!(!eff_prepress.overprint_black_text);
    assert_eq!(eff_pdf.standard, PdfStandard::PdfA2b);

    // 4. EPUB 3.3 stylesheet carries all P0-P2 sorane-mark class rules.
    let mut epub_opts = EpubOptions::default();
    epub_opts.title = Some("EPUB Parity".to_owned());
    epub_opts.lang = Some("ja".to_owned());
    let epub_bytes = render_html_to_epub(
        "<section class=\"sorane-theorem\"><p><ruby>親<rt>上</rt><rtc>下</rtc></ruby></p></section>",
        &[],
        &epub_opts,
    )
    .expect("render epub");
    let entries = unpack_epub_entries(&epub_bytes);
    let css_bytes = entries
        .iter()
        .find(|(name, _)| name.ends_with(".css"))
        .map(|(_, bytes)| bytes)
        .expect("EPUB must contain a CSS stylesheet");
    let epub_css = String::from_utf8_lossy(css_bytes);
    for needle in [
        "ruby rtc",
        ".sorane-nobr",
        ".sorane-horizontal",
        ".sorane-smallcaps",
        ".sorane-dropcap",
        ".sorane-equation",
        ".sorane-theorem",
        ".sorane-proof",
        ".sorane-qed",
        ".sorane-epigraph",
        "table > caption",
    ] {
        assert!(
            epub_css.contains(needle),
            "EPUB CSS missing {needle:?}:\n{epub_css}"
        );
    }
}

#[test]
fn v2_vertical_double_ruby_places_rtc_on_opposite_side() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
@page { size: A5; margin: 16mm; }
body { writing-mode: vertical-rl; font-size: 11pt; line-height: 1.8; }
</style></head>
<body>
<p>本文の<ruby>親<rt>上</rt><rtc>下</rtc></ruby>の例です。</p>
</body>
</html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate vertical double ruby");
    let page = &tree.pages[0];
    let mut base_x = None;
    let mut rt_x = None;
    let mut rtc_x = None;
    for tagged in &page.items {
        if let DrawItem::TextRun { x, text, .. } = &tagged.item {
            match text.trim() {
                "親" => base_x = Some(*x),
                "上" => rt_x = Some(*x),
                "下" => rtc_x = Some(*x),
                _ => {}
            }
        }
    }
    let (bx, rx, cx) = (
        base_x.expect("base 親"),
        rt_x.expect("primary ruby 上"),
        rtc_x.expect("secondary ruby 下"),
    );
    assert!(
        rx > bx,
        "primary ruby 上 (x={rx}) should sit on the right of base 親 (x={bx}) in vertical-rl"
    );
    assert!(
        cx < bx,
        "secondary ruby 下 (x={cx}) should sit on the opposite (left) side of base 親 (x={bx}) in vertical-rl"
    );
}

#[test]
fn v2_leading_sorane_dropcap_wraps_paragraph_lines() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
@page { size: A5; margin: 15mm; }
body { font-size: 10pt; line-height: 1.4; }
.sorane-dropcap { float: left; font-size: 2.6em; line-height: 0.9; padding-inline-end: 0.12em; }
</style></head>
<body>
<p><span class="sorane-dropcap">T</span>his opening paragraph verifies that a leading floated dropcap span sits at the left margin and wraps subsequent body text cleanly beside it without overlap.</p>
</body>
</html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate dropcap");
    let page = &tree.pages[0];
    let mut cap_x = None;
    let mut cap_fs = 0.0_f32;
    let mut body_x = None;
    for tagged in &page.items {
        if let DrawItem::TextRun {
            x,
            font_size_pt,
            text,
            ..
        } = &tagged.item
        {
            if text.trim() == "T" && *font_size_pt > 20.0 {
                cap_x = Some(*x);
                cap_fs = *font_size_pt;
            } else if body_x.is_none() && text.contains("his") {
                body_x = Some(*x);
            }
        }
    }
    let dx = cap_x.expect("dropcap T must render at >20pt");
    let bx = body_x.expect("body text following dropcap");
    assert!(cap_fs > 20.0, "expected dropcap >20pt, got {cap_fs}");
    assert!(
        bx > dx + 12.0,
        "body line 1 (x={bx}) should wrap to the right of dropcap (x={dx})"
    );
}

#[test]
fn v2_proof_qed_is_flush_right_and_clears_next_section() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><style>
@page { size: A4; margin: 20mm; }
.sorane-proof { margin-block: 0.7em; }
.sorane-proof-header { font-style: italic; font-weight: bold; }
.sorane-qed { float: right; }
</style></head>
<body>
<section class="sorane-proof">
  <header class="sorane-proof-header">Proof</header>
  <div class="sorane-proof-body">
    <p>Direct proof body text.</p>
    <span class="sorane-qed" aria-hidden="true">□</span>
  </div>
</section>
<p>Following paragraph after proof.</p>
</body>
</html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate proof");
    let page = &tree.pages[0];
    let mut qed_x = None;
    let mut qed_y = None;
    let mut after_y = None;
    for tagged in &page.items {
        if let DrawItem::TextRun {
            x,
            baseline_y,
            text,
            ..
        } = &tagged.item
        {
            if text.contains('□') {
                qed_x = Some(*x);
                qed_y = Some(*baseline_y);
            } else if text.contains("Following") {
                after_y = Some(*baseline_y);
            }
        }
    }
    let qx = qed_x.expect("QED square □ must be rendered");
    assert!(
        qx > page.size.width_pt * 0.75,
        "QED square □ should be flush-right (x={qx}, page_w={})",
        page.size.width_pt
    );
    if let (Some(qy), Some(ay)) = (qed_y, after_y) {
        assert!(
            ay > qy + 4.0,
            "following paragraph (y={ay}) must clear QED marker (y={qy})"
        );
    }
}

#[test]
fn v2_vertical_details_caution_callout_emits_red_accent_chrome() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><meta charset="utf-8"><style>
@page { size: A5; margin: 16mm; }
body { writing-mode: vertical-rl; font-size: 10.5pt; }
</style></head>
<body>
<details class="callout callout-caution" data-callout="caution">
  <summary>危険</summary>
  <p>この操作は取り消せません。</p>
</details>
</body>
</html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).expect("paginate vertical caution details");
    let page = &tree.pages[0];
    let has_caution_accent = page.items.iter().any(|tagged| match &tagged.item {
        DrawItem::Line { color, .. } => {
            let rgba = color.to_rgba_fallback();
            rgba.r > 180 && rgba.g < 80
        }
        _ => false,
    });
    assert!(
        has_caution_accent,
        "expected vertical <details class=\"callout callout-caution\"> to emit red accent bar"
    );
}

#[test]
fn v2_epub_css_and_semantic_epub_type_parity() {
    let html = r##"<!doctype html>
<html lang="ja">
<body>
<section class="sorane-matter sorane-matter-front" data-matter="front">
  <nav class="table-of-contents" role="doc-toc"><ul><li><a href="#ch1">第1章</a></li></ul></nav>
</section>
<section class="sorane-matter sorane-matter-main" data-matter="main">
  <h1 id="ch1">第1章</h1>
  <figure class="sorane-epigraph"><blockquote><p>引用</p></blockquote></figure>
  <p>本文<a href="#sorane-fn-1" role="doc-noteref">1</a><span class="sorane-sidenote">傍注</span></p>
  <aside class="callout callout-caution"><p class="callout-title">Caution</p><p>危険。</p></aside>
</section>
<section class="sorane-matter sorane-matter-appendix" data-matter="appendix"><h1>付録</h1></section>
<section class="sorane-matter sorane-matter-back" data-matter="back">
  <section class="sorane-bibliography" role="doc-bibliography"><p>文献</p></section>
  <section class="sorane-endnotes" role="doc-endnotes"><div id="sorane-fn-1"><p>脚注本文</p></div></section>
</section>
</body>
</html>"##;
    let mut epub_opts = EpubOptions::default();
    epub_opts.title = Some("V2 EPUB Parity".to_owned());
    epub_opts.lang = Some("ja".to_owned());
    let epub_bytes = render_html_to_epub(html, &[], &epub_opts).expect("render v2 epub");
    let entries = unpack_epub_entries(&epub_bytes);
    let css = entries
        .iter()
        .find(|(name, _)| name.ends_with(".css"))
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("EPUB CSS");
    for needle in [
        ".callout",
        ".callout-caution",
        ".sorane-emphasis",
        ".sorane-sidenote",
    ] {
        assert!(css.contains(needle), "EPUB CSS missing {needle:?}:\n{css}");
    }
    let xhtml = entries
        .iter()
        .filter(|(name, _)| name.ends_with(".xhtml") && !name.ends_with("nav.xhtml"))
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    for attr in [
        "epub:type=\"frontmatter\"",
        "epub:type=\"bodymatter\"",
        "epub:type=\"appendix\"",
        "epub:type=\"backmatter\"",
        "epub:type=\"epigraph\"",
        "epub:type=\"bibliography\"",
        "epub:type=\"toc\"",
        "epub:type=\"noteref\"",
        "epub:type=\"footnote\"",
        "epub:type=\"footnotes\"",
    ] {
        assert!(
            xhtml.contains(attr),
            "EPUB XHTML missing {attr:?}:\n{xhtml}"
        );
    }
}
