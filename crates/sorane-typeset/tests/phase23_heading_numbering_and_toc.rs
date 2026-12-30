// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 23 integration tests (Heading Auto-Numbering & Multi-Level TOC):
//! - HTML5 `[hidden]` UA rule (`display: none`, no counter increment, excluded from outlines/TOC, author override)
//! - General `target-counter(target, counter [, style])` and `target-counters(target, counter, sep [, style])`
//! - `combine_webpub_chapters` duplicate heading ID scoping & `data-matter` / `data-matter-start` passthrough
//! - Engine-built-in `<nav role="doc-toc" data-toc-auto data-toc-depth="N">` multi-pass expansion & authored TOC safety
//! - Vertical (`vertical-rl`) `leader()` support + `data-toc-auto` + `hayro` rasterization & byte-identical determinism

use std::{fs, path::Path, sync::Arc};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, PageFragment},
    pdf::PdfOptions,
    render_html_to_pdf,
    webpub::{WebPubLink, WebPubManifest, combine_webpub_chapters},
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

#[test]
fn hidden_ua_rule_hides_heading_skips_counter_and_allows_override() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 16mm; }
body { counter-reset: chapter; }
h1 { counter-increment: chapter; }
h1::before { content: "第" counter(chapter) "章 "; }
</style></head>
<body>
  <h1 hidden>奥付</h1>
  <h1>はじめに</h1>
  <h1>本論</h1>
</body>
</html>"#;

    let (tree, _pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let text: String = tree.pages.iter().map(page_all_text).collect();
    assert!(
        !text.contains("奥付"),
        "hidden heading must not render: {text}"
    );
    assert!(
        text.contains("第1章 はじめに"),
        "hidden heading must not increment counter: {text}"
    );
    assert!(
        text.contains("第2章 本論"),
        "subsequent chapter should be 2: {text}"
    );
    assert!(
        !tree.outlines.iter().any(|o| o.title.contains("奥付")),
        "hidden heading must not appear in PDF outlines: {:?}",
        tree.outlines
    );

    // Author CSS can override UA `[hidden] { display: none; }`.
    let override_html = r#"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 16mm; }
[hidden] { display: block; }
</style></head>
<body>
  <h1 hidden>表示される奥付</h1>
</body>
</html>"#;
    let (ov_tree, _) =
        render_html_to_pdf(override_html, &[], &fonts, &PdfOptions::default()).unwrap();
    let ov_text: String = ov_tree.pages.iter().map(page_all_text).collect();
    assert!(
        ov_text.contains("表示される奥付"),
        "author CSS must override UA [hidden]: {ov_text}"
    );
}

#[test]
fn target_counter_and_target_counters_converge_for_non_page_counters() {
    let fonts = load_fonts();
    let html = r##"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 16mm; }
body { counter-reset: chapter; }
h1 { counter-increment: chapter; counter-reset: section; break-before: page; }
h1:first-of-type { break-before: auto; }
h1::before { content: "第" counter(chapter) "章 "; }
h2 { counter-increment: section; }
h2::before { content: counter(chapter) "." counter(section) " "; }
.xref-ch::after { content: "第" target-counter(attr(href url), chapter) "章"; }
.xref-ch-ja::after { content: "第" target-counter(attr(href url), chapter, japanese-informal) "章"; }
.xref-sec::after { content: target-counter(attr(href url), chapter) "." target-counter(attr(href url), section) "節"; }
.xref-nested::after { content: target-counters(attr(href url), item, "."); }
ol { counter-reset: item; list-style: none; }
li { counter-increment: item; }
</style></head>
<body>
  <p>参照: <a class="xref-ch" href="#ch-alpha">→</a> / <a class="xref-ch-ja" href="#ch-beta">→</a> / <a class="xref-sec" href="#sec-b1">→</a> / <a class="xref-nested" href="#nested-li">→</a></p>
  <h1 id="ch-alpha">アルファ</h1>
  <ol>
    <li>One</li>
    <li>Two
      <ol>
        <li id="nested-li">Two-One</li>
      </ol>
    </li>
  </ol>
  <h1 id="ch-beta">ベータ</h1>
  <h2 id="sec-b1">詳細</h2>
</body>
</html>"##;

    let (tree, pdf) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(
        tree.convergence.converged,
        "target-counter/target-counters must converge: {:?}",
        tree.convergence
    );
    let p1 = page_all_text(&tree.pages[0]);
    assert!(
        p1.contains("第1章"),
        "missing target-counter chapter=1: {p1}"
    );
    assert!(
        p1.contains("第二章"),
        "missing japanese-informal target-counter chapter=2: {p1}"
    );
    assert!(
        p1.contains("2.1節"),
        "missing target-counter section=2.1: {p1}"
    );
    assert!(p1.contains("2.1"), "missing target-counters item=2.1: {p1}");
    assert!(count_non_white_pixels(&pdf, 0) > 100);
}

#[test]
fn webpub_scopes_duplicate_ids_and_propagates_matter_metadata() {
    let manifest = WebPubManifest {
        name: Some("Matter Book".to_owned()),
        in_language: Some("ja".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "front.md".to_owned(),
                name: Some("はじめに".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch1.md".to_owned(),
                name: Some("第一章".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch2.md".to_owned(),
                name: Some("第二章".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "app.md".to_owned(),
                name: Some("付録".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        ..Default::default()
    };

    let chapters = vec![
        (
            "front.md".to_owned(),
            r#"<html><head><meta name="sorane.matter" content="front"><meta name="sorane.numbered" content="false"></head><body><h1 id="preface">はじめに</h1><p><a href="ch1.md#まとめ">ch1まとめ</a> <a href="ch2.html#まとめ">ch2まとめ</a> <a href="ch1.md#unique-sec">unique</a></p></body></html>"#.to_owned(),
        ),
        (
            "ch1.md".to_owned(),
            r##"<html><head><meta name="sorane.matter" content="main"></head><body><h1>第1章</h1><h2 id="unique-sec">固有節</h2><h2 id="まとめ">まとめ</h2><p><a href="#まとめ">自章まとめ</a></p></body></html>"##.to_owned(),
        ),
        (
            "ch2.md".to_owned(),
            r#"<html><body data-matter="main"><h1 id="ch2-top">第2章</h1><h2 id="まとめ">まとめ</h2><!-- id="まとめ" --></body></html>"#.to_owned(),
        ),
        (
            "app.md".to_owned(),
            r#"<html><head><meta name="sorane.matter" content="appendix"><meta name="sorane.toc" content="false"></head><body><h1>付録A</h1></body></html>"#.to_owned(),
        ),
    ];

    let (combined, _) = combine_webpub_chapters(&manifest, &chapters, &[]);
    // Unique IDs remain untouched.
    assert!(combined.contains(r#"id="preface""#), "{combined}");
    assert!(combined.contains(r#"id="unique-sec""#), "{combined}");
    assert!(combined.contains(r##"href="#unique-sec""##), "{combined}");
    // Duplicate IDs across ch1 (idx 1) and ch2 (idx 2) are chapter-scoped.
    assert!(combined.contains(r#"id="wp-c1-まとめ""#), "{combined}");
    assert!(combined.contains(r#"id="wp-c2-まとめ""#), "{combined}");
    assert!(combined.contains(r##"href="#wp-c1-まとめ""##), "{combined}");
    assert!(combined.contains(r##"href="#wp-c2-まとめ""##), "{combined}");
    // HTML comment must not be rewritten.
    assert!(combined.contains(r#"<!-- id="まとめ" -->"#), "{combined}");
    // Matter metadata & transitions.
    assert!(
        combined.contains(r#"data-matter="front" data-matter-start="front" data-numbered="false""#),
        "{combined}"
    );
    assert!(
        combined.contains(r#"data-chapter-url="ch1.md" data-chapter-title="第一章" data-matter="main" data-matter-start="main""#),
        "{combined}"
    );
    assert!(
        !combined.contains(r#"data-chapter-url="ch2.md" data-chapter-title="第二章" data-matter="main" data-matter-start="main""#),
        "second main chapter must NOT emit data-matter-start:\n{combined}"
    );
    assert!(
        combined
            .contains(r#"data-matter="appendix" data-matter-start="appendix" data-toc="false""#),
        "{combined}"
    );
}

#[test]
fn auto_toc_expands_multilevel_and_respects_exclusions_and_authored_toc() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 16mm; }
body { counter-reset: chapter; }
.cover { break-after: page; }
nav[role="doc-toc"] { break-after: page; font-size: 10pt; }
h1:not(.no-number) { counter-increment: chapter; counter-reset: section; break-before: page; }
h1:not(.no-number)::before { content: "第" counter(chapter) "章 "; }
h2:not(.no-number) { counter-increment: section; counter-reset: subsection; }
h2:not(.no-number)::before { content: counter(chapter) "." counter(section) " "; }
</style></head>
<body>
  <div class="cover" role="doc-cover"><h1 class="no-number">表紙タイトル</h1></div>
  <nav role="doc-toc" data-toc-auto data-toc-depth="2">
    <h1 class="no-number no-toc">目次</h1>
  </nav>
  <h1 id="ch1">基礎知識</h1>
  <h2 id="sec1-1">用語の定義</h2>
  <h3>深さ3は除外</h3>
  <h1 id="ch2">応用</h1>
  <h2 class="no-toc">目次に載らない節</h2>
  <h1 hidden>非表示奥付</h1>
  <div role="doc-colophon"><h1 class="no-number">奥付</h1></div>
</body>
</html>"#;

    let (tree, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "auto-TOC PDF must be byte-identical");
    assert!(
        tree.convergence.converged,
        "auto-TOC must converge: {:?}",
        tree.convergence
    );

    let toc_page = page_all_text(&tree.pages[1]);
    assert!(toc_page.contains("目次"), "TOC heading missing: {toc_page}");
    assert!(
        toc_page.contains("第1章 基礎知識"),
        "TOC missing ch1 with prefix: {toc_page}"
    );
    assert!(
        toc_page.contains("1.1 用語の定義"),
        "TOC missing h2 with prefix: {toc_page}"
    );
    assert!(
        toc_page.contains("第2章 応用"),
        "TOC missing ch2 with prefix: {toc_page}"
    );
    assert!(
        !toc_page.contains("表紙タイトル")
            && !toc_page.contains("深さ3は除外")
            && !toc_page.contains("目次に載らない節")
            && !toc_page.contains("非表示奥付")
            && !toc_page.contains("奥付"),
        "excluded headings leaked into TOC: {toc_page}"
    );
    let toc_has_ch1_link = tree.pages[1]
        .items
        .iter()
        .any(|ti| matches!(&ti.item, DrawItem::TextRun { href: Some(h), .. } if h == "#ch1"));
    assert!(toc_has_ch1_link, "auto-TOC must emit clickable #ch1 link");

    // Authored TOC containing <ul> MUST NOT be overwritten by auto-expansion.
    let authored_html = r##"<!doctype html>
<html lang="ja">
<head><style>@page { size: A5; margin: 16mm; }</style></head>
<body>
  <nav role="doc-toc" data-toc-auto>
    <ul><li><a href="#ch1">手書き項目</a></li></ul>
  </nav>
  <h1 id="ch1">自動収集されない見出し</h1>
</body>
</html>"##;
    let (auth_tree, _) =
        render_html_to_pdf(authored_html, &[], &fonts, &PdfOptions::default()).unwrap();
    let auth_p1 = page_all_text(&auth_tree.pages[0]);
    assert!(auth_p1.contains("手書き項目"), "{auth_p1}");
    assert_eq!(
        auth_p1.matches("自動収集されない見出し").count(),
        1,
        "authored TOC must not duplicate body heading: {auth_p1}"
    );
}

#[test]
fn vertical_leader_and_auto_toc_render_deterministically() {
    let fonts = load_fonts();
    let html = r#"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 18mm; }
html, body { writing-mode: vertical-rl; font-size: 11pt; line-height: 1.7; }
nav[role="doc-toc"] { break-after: page; --sorane-toc-leader: "・"; }
nav[role="doc-toc"] a::after { content: leader("・") target-counter(attr(href url), page); }
h1 { break-before: page; }
</style></head>
<body>
  <nav role="doc-toc" data-toc-auto data-toc-depth="1">
    <h1 class="no-toc">目次</h1>
  </nav>
  <h1 id="v1">第一話 はじまり</h1>
  <p>縦書きの本文テキストです。</p>
  <h1 id="v2">第二話 つづき</h1>
  <p>次の章の縦書き本文テキストです。</p>
</body>
</html>"#;

    let (tree, pdf1) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    let (_, pdf2) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf1, pdf2, "vertical auto-TOC PDF must be byte-identical");
    assert!(
        tree.convergence.converged,
        "vertical auto-TOC must converge: {:?}",
        tree.convergence
    );
    let toc_text = page_all_text(&tree.pages[0]);
    assert!(
        toc_text.contains("第一話") && toc_text.contains("第二話"),
        "vertical TOC missing headings: {toc_text}"
    );
    assert!(
        toc_text.contains("・・・"),
        "vertical leader should repeat specified '・' character: {toc_text}"
    );
    assert!(count_non_white_pixels(&pdf1, 0) > 150);

    // Also verify authored vertical CSS `leader("・") target-counter(...)` directly.
    let authored_v = r##"<!doctype html>
<html lang="ja">
<head><style>
@page { size: A5; margin: 18mm; }
html, body { writing-mode: vertical-rl; font-size: 11pt; }
nav a::after { content: leader("・") target-counter(attr(href url), page); }
h1 { break-before: page; }
</style></head>
<body>
  <nav><p><a href="#t1">縦組手動目次</a></p></nav>
  <h1 id="t1">対象見出し</h1>
</body>
</html>"##;
    let (v_tree, v_pdf) =
        render_html_to_pdf(authored_v, &[], &fonts, &PdfOptions::default()).unwrap();
    let vp1 = page_all_text(&v_tree.pages[0]);
    assert!(
        vp1.contains("縦組手動目次") && vp1.contains("・・・") && vp1.contains('2'),
        "authored vertical leader + target-counter missing: {vp1}"
    );
    assert!(count_non_white_pixels(&v_pdf, 0) > 100);
}

#[cfg(feature = "cli")]
#[test]
fn cli_sorane_mark_toml_heading_numbering_multilevel_toc_and_roman_frontmatter() {
    use std::{
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sorane-typeset-phase23-cli-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();

    fs::write(
        dir.join("sorane-mark.toml"),
        concat!(
            "[publication]\n",
            "title = \"テスト書籍\"\n",
            "lang = \"ja\"\n",
            "size = \"A5\"\n",
            "margin = \"16mm\"\n",
            "toc = true\n",
            "toc_title = \"目次\"\n",
            "toc_depth = 2\n",
            "heading_numbers = true\n",
            "heading_number_depth = 3\n",
            "heading_number_style = \"chapter-ja\"\n",
            "frontmatter_roman_pages = true\n",
            "inline_footnotes = true\n",
            "sectionize = true\n",
            "allow_safe_html = true\n",
            "target_counter_pages = true\n",
            "entries = [\"cover.md\", \":toc\", \"intro.md\", \"ch1.md\", \"ch2.md\", \"app1.md\", \"end.md\", \"colophon.md\"]\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("cover.md"),
        "---\nmatter: front\ntoc: false\n---\n\n# テスト書籍 {.cover}\n",
    )
    .unwrap();
    fs::write(
        dir.join("intro.md"),
        "---\nmatter: front\n---\n\n# はじめに\n\n前付け本文。\n",
    )
    .unwrap();
    fs::write(
        dir.join("ch1.md"),
        "---\nmatter: main\n---\n\n# 基礎\n\n## 用語\n\n### 深さ3\n\n## まとめ\n\n第1章まとめ本文。\n",
    )
    .unwrap();
    fs::write(
        dir.join("ch2.md"),
        "---\nmatter: main\n---\n\n# 実践\n\n## まとめ\n\n第2章まとめ本文。\n",
    )
    .unwrap();
    fs::write(
        dir.join("app1.md"),
        "---\nmatter: appendix\n---\n\n# 補足資料\n\n## 参照表\n\n付録本文。\n",
    )
    .unwrap();
    fs::write(
        dir.join("end.md"),
        "---\nmatter: back\n---\n\n# おわりに\n\n後付け本文。\n",
    )
    .unwrap();
    fs::write(
        dir.join("colophon.md"),
        "---\nmatter: back\n---\n\n# 奥付 {hidden}\n\n<section role=\"doc-colophon\">\n\n発行者情報\n\n</section>\n",
    )
    .unwrap();

    let pdf_path = dir.join("book.pdf");
    let report_path = dir.join("report.json");
    let ir_path = dir.join("ir.json");
    let toml_path = dir.join("sorane-mark.toml");

    let out = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
        .args([
            "--auto-fonts",
            "--strict-layout",
            "--layout-report",
            report_path.to_str().unwrap(),
            "--dump-ir",
            ir_path.to_str().unwrap(),
            "-o",
            pdf_path.to_str().unwrap(),
            toml_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "sorane-typeset failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(&report_path).unwrap()).unwrap();
    assert_eq!(report["convergence"]["converged"], true, "{report}");

    let outline_titles: Vec<String> = report["outlines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["title"].as_str().unwrap().to_owned())
        .collect();
    for expected in [
        "はじめに",
        "第1章 基礎",
        "1.1 用語",
        "1.1.1 深さ3",
        "第2章 実践",
        "付録A 補足資料",
        "A.1 参照表",
        "おわりに",
    ] {
        assert!(
            outline_titles.iter().any(|t| t == expected),
            "missing outline {expected:?} in {outline_titles:?}"
        );
    }
    assert!(
        !outline_titles.iter().any(|t| t.contains("奥付")),
        "hidden colophon leaked into outlines: {outline_titles:?}"
    );

    let ir: serde_json::Value = serde_json::from_slice(&fs::read(&ir_path).unwrap()).unwrap();
    let pages = ir["pages"].as_array().unwrap();
    let text_of_page = |p: &serde_json::Value| -> String {
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|it| it["item"]["TextRun"]["text"].as_str())
            .collect::<Vec<_>>()
            .join("")
    };

    // Page 2 is TOC (inserted at `:toc` slot right after cover).
    let toc_text = text_of_page(&pages[1]);
    for expected in [
        "目次",
        "はじめに",
        "第1章 基礎",
        "1.1 用語",
        "1.2 まとめ",
        "第2章 実践",
        "2.1 まとめ",
        "付録A 補足資料",
        "A.1 参照表",
        "おわりに",
    ] {
        assert!(
            toc_text.contains(expected),
            "TOC missing {expected:?}:\n{toc_text}"
        );
    }
    assert!(
        !toc_text.contains("テスト書籍")
            && !toc_text.contains("深さ3")
            && !toc_text.contains("奥付"),
        "excluded headings leaked into TOC:\n{toc_text}"
    );

    // Frontmatter pages use roman numerals (i, ii, iii) and ch1 resets display_page to 1.
    assert!(
        pages[1]["page_name"].as_str() == Some("frontmatter"),
        "TOC should use frontmatter named page: {:?}",
        pages[1]["page_name"]
    );
    assert!(
        toc_text.contains("ii"),
        "TOC page should show roman numeral ii: {toc_text}"
    );
    let ch1_page = pages
        .iter()
        .find(|p| text_of_page(p).contains("第1章 基礎") && !text_of_page(p).contains("目次"))
        .expect("ch1 page");
    assert_eq!(
        ch1_page["display_page_number"], 1,
        "ch1 must reset display_page_number to 1: {ch1_page:?}"
    );

    // Duplicate "まとめ" links on TOC page must point to two distinct anchors on distinct pages.
    let anchors = report["anchors"].as_object().unwrap();
    let matome_hrefs: Vec<String> = pages[1]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|it| {
            let text = it["item"]["TextRun"]["text"].as_str()?;
            let href = it["item"]["TextRun"]["href"].as_str()?;
            (text.contains("まとめ")).then(|| href.trim_start_matches('#').to_owned())
        })
        .collect();
    let unique_hrefs: std::collections::BTreeSet<_> = matome_hrefs.into_iter().collect();
    assert_eq!(
        unique_hrefs.len(),
        2,
        "duplicate まとめ headings must get distinct scoped anchors: {unique_hrefs:?}"
    );
    let matome_pages: std::collections::BTreeSet<_> = unique_hrefs
        .iter()
        .map(|id| anchors[id]["display_page_number"].as_u64().unwrap())
        .collect();
    assert_eq!(
        matome_pages.len(),
        2,
        "duplicate まとめ anchors must map to distinct pages: {unique_hrefs:?} -> {matome_pages:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
