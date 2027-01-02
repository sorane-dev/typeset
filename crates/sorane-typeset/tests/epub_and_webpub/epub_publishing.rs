// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for EPUB 3.3 publishing covering:
//! - General technical books (multi-chapter WebPub, code blocks, tables, SVG, MathML,
//!   base64/local image extraction & deduplication, cross-chapter links, popup footnotes, cover)
//! - Japanese vertical writing (`vertical-rl`, `vertical-lr`, `page-progression-direction="rtl"`,
//!   EBPAJ/Densho-kyo CSS, ruby, tate-chu-yoko, bouten, IVS preservation, horizontal code islands)
//! - Strict OCF ZIP layout and XML 1.0 well-formedness via `sorane_xml`
//! - Byte-identical determinism and WASM options parsing
//! - End-to-end CLI publishing for Markdown and `sorane-mark.toml` projects without font flags

use std::collections::BTreeMap;

use sorane_typeset::{
    epub::{
        EpubAsset, EpubOptions, EpubWritingMode, render_html_to_epub,
        render_webpub_chapters_to_epub,
    },
    wasm::{parse_epub_options_json, parse_epub_writing_mode},
    webpub::{WebPubLink, WebPubManifest},
};

/// Minimal valid 1x1 red PNG for testing binary image extraction and covers.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Parse all entries out of a ZIP archive and validate OCF EPUB `mimetype` first-entry rules.
fn unpack_and_validate_epub_zip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    assert!(bytes.len() >= 58, "EPUB archive too small");
    // OCF 3.3 §4.2: first entry must be uncompressed `mimetype` with 0 extra field.
    assert_eq!(&bytes[0..4], b"PK\x03\x04", "must start with ZIP LFH");
    assert_eq!(
        u16::from_le_bytes([bytes[8], bytes[9]]),
        0,
        "mimetype must be Stored (method 0)"
    );
    assert_eq!(
        u16::from_le_bytes([bytes[26], bytes[27]]),
        8,
        "first entry name must be 8 bytes ('mimetype')"
    );
    assert_eq!(
        u16::from_le_bytes([bytes[28], bytes[29]]),
        0,
        "mimetype must have 0-byte extra field"
    );
    assert_eq!(&bytes[30..38], b"mimetype");
    assert_eq!(&bytes[38..58], b"application/epub+zip");

    // Walk local file headers until central directory.
    let mut entries = BTreeMap::new();
    let mut off = 0usize;
    while off + 4 <= bytes.len() && &bytes[off..off + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes([bytes[off + 8], bytes[off + 9]]);
        let comp_size = u32::from_le_bytes([
            bytes[off + 18],
            bytes[off + 19],
            bytes[off + 20],
            bytes[off + 21],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            bytes[off + 22],
            bytes[off + 23],
            bytes[off + 24],
            bytes[off + 25],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[off + 26], bytes[off + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[off + 28], bytes[off + 29]]) as usize;
        let name_start = off + 30;
        let name_end = name_start + name_len;
        let name = String::from_utf8(bytes[name_start..name_end].to_vec()).expect("UTF-8 zip path");
        let data_start = name_end + extra_len;
        let data_end = data_start + comp_size;
        let raw_payload = &bytes[data_start..data_end];

        let decoded = match method {
            0 => raw_payload.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(raw_payload)
                .unwrap_or_else(|e| panic!("failed to inflate {name}: {e:?}")),
            other => panic!("unsupported ZIP method {other} for {name}"),
        };
        assert_eq!(
            decoded.len(),
            uncomp_size,
            "uncompressed size mismatch for {name}"
        );
        assert!(
            entries.insert(name.clone(), decoded).is_none(),
            "duplicate ZIP entry {name}"
        );
        off = data_end;
    }

    assert_eq!(
        &bytes[off..off + 4],
        b"PK\x01\x02",
        "expected central directory after local entries"
    );

    // Every XML/XHTML/OPF/NCX file inside the EPUB must be strictly well-formed XML.
    for (name, payload) in &entries {
        if name.ends_with(".xml")
            || name.ends_with(".opf")
            || name.ends_with(".xhtml")
            || name.ends_with(".ncx")
        {
            let text = std::str::from_utf8(payload)
                .unwrap_or_else(|e| panic!("{name} is not valid UTF-8: {e}"));
            let xml_body = if name.ends_with(".xhtml") {
                assert!(
                    text.contains("<!DOCTYPE html>"),
                    "{name} must include HTML5 DOCTYPE declaration"
                );
                text.replacen("<!DOCTYPE html>\n", "", 1)
            } else {
                text.to_owned()
            };
            sorane_xml::parse_xml_with_options(&xml_body, sorane_xml::XmlParseOptions::default())
                .unwrap_or_else(|e| panic!("{name} failed strict XML parsing: {e}\n{text}"));
        }
    }

    entries
}

#[test]
fn epub_generated_heading_ids_skip_later_authored_ids() {
    let html = r#"<h1>Start</h1><h2 id="sec-1">Authored</h2><h2>End</h2>"#;
    let epub = render_html_to_epub(html, &[], &EpubOptions::default()).unwrap();
    let files = unpack_and_validate_epub_zip(&epub);
    let chapter = std::str::from_utf8(&files["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(chapter.contains(r#"<h1 id="sec-2">Start</h1>"#));
    assert!(chapter.contains(r#"<h2 id="sec-1">Authored</h2>"#));
    assert!(chapter.contains(r#"<h2 id="sec-3">End</h2>"#));
}

#[test]
fn epub_keeps_label_text_and_only_references_surviving_elements() {
    let html = r#"<!doctype html><html lang="en"><body>
        <input type="radio" id="tab" checked>
        <label class="tab" for="tab">Print <em>edition</em></label>
        <label for="inside">Hidden control</label>
        <form><meter id="inside" value="1"></meter></form>
        <label for="missing">No target</label>
        <label for="note">Not a control</label><p id="note">Notes</p>
        <label for="progress">Progress</label><progress id="progress"></progress>
        <meter id="level" value="0.5"></meter><label for="level">Level</label>
        <label for="result">Result</label>
        <output id="result" for="tab level missing progress">42</output>
        <output for="tab">Fallback</output>
    </body></html>"#;
    let epub = render_html_to_epub(html, &[], &EpubOptions::default()).unwrap();
    let files = unpack_and_validate_epub_zip(&epub);
    let chapter = std::str::from_utf8(&files["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(!chapter.contains("<input"));
    assert!(!chapter.contains("<form"));
    assert!(chapter.contains(r#"<label class="tab">Print <em>edition</em></label>"#));
    for text in ["Hidden control", "No target", "Not a control"] {
        assert!(chapter.contains(&format!("<label>{text}</label>")));
    }
    for id in ["progress", "level", "result"] {
        assert!(chapter.contains(&format!(r#"<label for="{id}">"#)));
    }
    assert!(chapter.contains(r#"for="level progress">42</output>"#));
    assert!(chapter.contains("<output>Fallback</output>"));
}

#[test]
fn technical_book_epub_multichapter_code_tables_svg_math_images_footnotes() {
    use base64::Engine as _;
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(TINY_PNG);
    let data_uri = format!("data:image/png;base64,{png_b64}");

    let manifest = WebPubManifest {
        name: Some("Rust Systems Handbook".to_owned()),
        in_language: Some("en".to_owned()),
        reading_progression: Some("ltr".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "ch01.md".to_owned(),
                name: Some("Chapter 1: Architecture".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch02.md".to_owned(),
                name: Some("Chapter 2: Math & Diagrams".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        resources: Vec::new(),
        prepress: None,
    };

    let ch1 = format!(
        r##"<!doctype html><html lang="en"><head>
        <title>Chapter 1: Architecture</title>
        <style>
          @page {{ size: A5; margin: 18mm; @top-center {{ content: "Running"; }} }}
          .note {{ border-left: 3px solid #0969da; padding-left: 0.8em; }}
        </style>
        </head><body>
        <h1>Chapter 1: Architecture</h1>
        <p>See <a href="ch02.md#pipeline">the pipeline diagram</a><a class="footnote-ref" href="#fn-1">1</a>.</p>
        <h2>Memory Safety</h2>
        <pre><code class="language-rust">fn main() {{ println!("hello &amp; world"); }}</code></pre>
        <table>
          <thead><tr><th>Mode</th><th>Direction</th></tr></thead>
          <tbody><tr><td>Tech</td><td>LTR</td></tr></tbody>
        </table>
        <figure><img src="{data_uri}" alt="Architecture Overview"><figcaption>Figure 1</figcaption></figure>
        <script>alert("must be stripped");</script>
        <section class="footnotes">
          <ol><li id="fn-1"><p>Zero-unsafe pure Rust pipeline.</p></li></ol>
        </section>
        </body></html>"##
    );

    let ch2 = format!(
        r##"<!doctype html><html lang="en"><head><title>Chapter 2: Math &amp; Diagrams</title></head><body>
        <h1>Chapter 2: Math &amp; Diagrams</h1>
        <h2 id="pipeline">Pipeline SVG &amp; MathML</h2>
        <svg viewBox="0 0 120 40" width="120" height="40">
          <defs><linearGradient id="g1"><stop offset="0%" stop-color="#fff"/></linearGradient></defs>
          <rect x="0" y="0" width="120" height="40" fill="url(#g1)"/>
        </svg>
        <math display="block"><msup><mi>e</mi><mrow><mi>i</mi><mi>π</mi></mrow></msup><mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>
        <p><img src="{data_uri}" alt="Reused Diagram"></p>
        </body></html>"##
    );

    let mut opts = EpubOptions::default();
    opts.authors = vec!["Sorane Team".to_owned()];
    opts.publisher = Some("Sorane Press".to_owned());
    opts.rights = Some("CC-BY-4.0".to_owned());
    opts.subjects = vec!["Rust".to_owned(), "Typesetting".to_owned()];
    opts.cover_image = Some(EpubAsset::new("images/cover.png", "image/png", TINY_PNG));

    let epub1 = render_webpub_chapters_to_epub(
        &manifest,
        &[
            ("ch01.md".to_owned(), ch1.clone()),
            ("ch02.md".to_owned(), ch2.clone()),
        ],
        &["@media print { .screen-only { display: none; } } .callout { padding: 8px; }"],
        &opts,
    )
    .expect("technical EPUB generation");

    let epub2 = render_webpub_chapters_to_epub(
        &manifest,
        &[("ch01.md".to_owned(), ch1), ("ch02.md".to_owned(), ch2)],
        &["@media print { .screen-only { display: none; } } .callout { padding: 8px; }"],
        &opts,
    )
    .expect("second EPUB generation");
    assert_eq!(
        epub1, epub2,
        "EPUB output must be byte-identical deterministic"
    );

    let files = unpack_and_validate_epub_zip(&epub1);
    assert!(files.contains_key("META-INF/container.xml"));
    assert!(files.contains_key("OEBPS/package.opf"));
    assert!(files.contains_key("OEBPS/nav.xhtml"));
    assert!(files.contains_key("OEBPS/toc.ncx"));
    assert!(files.contains_key("OEBPS/text/cover.xhtml"));
    assert!(files.contains_key("OEBPS/images/cover.png"));
    assert!(files.contains_key("OEBPS/styles/base.css"));
    assert!(files.contains_key("OEBPS/styles/book.css"));

    // Both chapters embedded the same PNG data URI -> deduplicated to 1 image asset + 1 cover.
    let extracted_images: Vec<&String> = files
        .keys()
        .filter(|k| k.starts_with("OEBPS/images/img-"))
        .collect();
    assert_eq!(
        extracted_images.len(),
        1,
        "identical data-URI images must deduplicate into one EPUB image asset: {extracted_images:?}"
    );
    assert_eq!(files[extracted_images[0]].as_slice(), TINY_PNG);

    let opf = std::str::from_utf8(&files["OEBPS/package.opf"]).unwrap();
    assert!(opf.contains("page-progression-direction=\"ltr\""));
    assert!(opf.contains("<dc:title>Rust Systems Handbook</dc:title>"));
    assert!(opf.contains("<dc:creator>Sorane Team</dc:creator>"));
    assert!(opf.contains("<dc:publisher>Sorane Press</dc:publisher>"));
    assert!(opf.contains("<dc:rights>CC-BY-4.0</dc:rights>"));
    assert!(opf.contains("properties=\"cover-image\""));
    assert!(opf.contains("properties=\"svg mathml\""));

    let ch1_xhtml = std::str::from_utf8(&files["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(ch1_xhtml.contains("class=\"hltr\""));
    assert!(ch1_xhtml.contains("href=\"ch002.xhtml#pipeline\""));
    assert!(ch1_xhtml.contains("epub:type=\"noteref\""));
    assert!(ch1_xhtml.contains("role=\"doc-noteref\""));
    assert!(ch1_xhtml.contains("epub:type=\"footnote\""));
    assert!(ch1_xhtml.contains("role=\"doc-footnote\""));
    assert!(!ch1_xhtml.contains("<script"));
    assert!(!ch1_xhtml.contains("data:image/png"));

    let ch2_xhtml = std::str::from_utf8(&files["OEBPS/text/ch002.xhtml"]).unwrap();
    assert!(ch2_xhtml.contains("xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(ch2_xhtml.contains("<linearGradient"));
    assert!(ch2_xhtml.contains("xmlns=\"http://www.w3.org/1998/Math/MathML\""));

    let book_css = std::str::from_utf8(&files["OEBPS/styles/book.css"]).unwrap();
    assert!(!book_css.contains("@page"));
    assert!(!book_css.contains("@media print"));
    assert!(book_css.contains(".note"));
    assert!(book_css.contains(".callout"));

    let nav = std::str::from_utf8(&files["OEBPS/nav.xhtml"]).unwrap();
    assert!(nav.contains("Chapter 1: Architecture"));
    assert!(nav.contains("Memory Safety"));
    assert!(nav.contains("Pipeline SVG &amp; MathML"));
    assert!(nav.contains("epub:type=\"landmarks\""));
}

#[test]
fn japanese_vertical_book_epub_rtl_ruby_tcy_bouten_ivs_and_code_island() {
    let manifest = WebPubManifest {
        name: Some("日本語縦書き組版入門".to_owned()),
        in_language: Some("ja".to_owned()),
        reading_progression: Some("rtl".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "chap1.html".to_owned(),
                name: Some("第一章　縦組の基礎".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "chap2.html".to_owned(),
                name: Some("第二章　技術解説".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        resources: Vec::new(),
        prepress: None,
    };

    let ch1 = r#"<!doctype html><html lang="ja"><head><title>第一章　縦組の基礎</title></head><body>
      <h1>第一章　縦組の基礎</h1>
      <p>東京都葛&#xE0100;飾区の<ruby>縦組<rp>（</rp><rt>たてぐみ</rt><rp>）</rp></ruby>は、<span class="tcy">20</span>世紀から続く<span class="bouten">美しい</span>伝統である。</p>
      <p>次章の<a href="chap2.html#code-sec">コード例</a>を参照。</p>
    </body></html>"#;

    let ch2 = r#"<!doctype html><html lang="ja"><head><title>第二章　技術解説</title></head><body>
      <h1>第二章　技術解説</h1>
      <h2 id="code-sec">横組みコードブロック</h2>
      <pre><code>let mode = "vertical-rl";</code></pre>
    </body></html>"#;

    // `EpubWritingMode::Auto` must infer `VerticalRl` from `inLanguage: "ja"` + `readingProgression: "rtl"`.
    let opts = EpubOptions::default();
    let epub = render_webpub_chapters_to_epub(
        &manifest,
        &[
            ("chap1.html".to_owned(), ch1.to_owned()),
            ("chap2.html".to_owned(), ch2.to_owned()),
        ],
        &[],
        &opts,
    )
    .expect("vertical Japanese EPUB generation");

    let files = unpack_and_validate_epub_zip(&epub);
    let opf = std::str::from_utf8(&files["OEBPS/package.opf"]).unwrap();
    assert!(opf.contains("page-progression-direction=\"rtl\""));
    assert!(opf.contains("<meta name=\"primary-writing-mode\" content=\"vertical-rl\"/>"));
    assert!(opf.contains("<dc:language>ja</dc:language>"));

    let base_css = std::str::from_utf8(&files["OEBPS/styles/base.css"]).unwrap();
    assert!(base_css.contains("writing-mode: vertical-rl;"));
    assert!(base_css.contains("-epub-writing-mode: vertical-rl;"));
    assert!(base_css.contains("-webkit-writing-mode: vertical-rl;"));
    assert!(base_css.contains("text-combine-upright: all;"));
    assert!(base_css.contains("-epub-text-combine: horizontal;"));
    assert!(base_css.contains("text-emphasis-style: filled sesame;"));
    assert!(base_css.contains("writing-mode: horizontal-tb;"));

    let ch1_xhtml = std::str::from_utf8(&files["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(ch1_xhtml.contains("class=\"vrtl\""));
    assert!(ch1_xhtml.contains("xml:lang=\"ja\" lang=\"ja\""));
    assert!(
        ch1_xhtml.contains("葛\u{E0100}飾区"),
        "IVS sequence must be preserved"
    );
    assert!(ch1_xhtml.contains("<ruby>縦組<rp>（</rp><rt>たてぐみ</rt><rp>）</rp></ruby>"));
    assert!(ch1_xhtml.contains("<span class=\"tcy\">20</span>"));
    assert!(ch1_xhtml.contains("href=\"ch002.xhtml#code-sec\""));

    let nav = std::str::from_utf8(&files["OEBPS/nav.xhtml"]).unwrap();
    assert!(nav.contains("class=\"vrtl\""));
    assert!(nav.contains("<h1>目次</h1>"));
    assert!(nav.contains("第一章　縦組の基礎"));
    assert!(nav.contains("横組みコードブロック"));
}

#[test]
fn vertical_lr_and_css_auto_detection_work() {
    let html = r#"<!doctype html><html lang="ja"><head><title>縦組LR</title></head><body><h1>見出し</h1><p>本文</p></body></html>"#;

    let mut opts = EpubOptions::default();
    opts.writing_mode = EpubWritingMode::VerticalLr;
    let epub_lr = render_html_to_epub(html, &[], &opts).unwrap();
    let files_lr = unpack_and_validate_epub_zip(&epub_lr);
    let opf_lr = std::str::from_utf8(&files_lr["OEBPS/package.opf"]).unwrap();
    assert!(opf_lr.contains("page-progression-direction=\"ltr\""));
    assert!(opf_lr.contains("<meta name=\"primary-writing-mode\" content=\"vertical-lr\"/>"));
    let ch_lr = std::str::from_utf8(&files_lr["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(ch_lr.contains("class=\"vltr\""));

    // Auto detection from CSS `writing-mode: vertical-rl`
    let epub_auto = render_html_to_epub(
        html,
        &["html { writing-mode: vertical-rl; }"],
        &EpubOptions::default(),
    )
    .unwrap();
    let files_auto = unpack_and_validate_epub_zip(&epub_auto);
    let opf_auto = std::str::from_utf8(&files_auto["OEBPS/package.opf"]).unwrap();
    assert!(opf_auto.contains("page-progression-direction=\"rtl\""));
}

#[test]
fn wasm_epub_options_parser_handles_defaults_vertical_and_errors() {
    assert_eq!(
        parse_epub_writing_mode("vertical").unwrap(),
        EpubWritingMode::VerticalRl
    );
    assert_eq!(
        parse_epub_writing_mode("vertical-lr").unwrap(),
        EpubWritingMode::VerticalLr
    );
    assert_eq!(
        parse_epub_writing_mode("horizontal").unwrap(),
        EpubWritingMode::HorizontalLtr
    );
    assert!(parse_epub_writing_mode("diagonal").is_err());

    use base64::Engine as _;
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(TINY_PNG);
    let json = format!(
        r#"{{
            "title": "WASM Book",
            "lang": "ja",
            "author": "Alice",
            "authors": ["Alice", "Bob"],
            "writing_mode": "vertical-rl",
            "publisher": "Sorane",
            "include_ncx": false,
            "cover_image_base64": "{png_b64}",
            "cover_media_type": "image/png"
        }}"#
    );
    let opts = parse_epub_options_json(Some(&json)).unwrap();
    assert_eq!(opts.title.as_deref(), Some("WASM Book"));
    assert_eq!(opts.authors, vec!["Alice".to_owned(), "Bob".to_owned()]);
    assert_eq!(opts.writing_mode, EpubWritingMode::VerticalRl);
    assert!(!opts.include_ncx);
    assert_eq!(opts.cover_image.as_ref().unwrap().bytes, TINY_PNG);
    assert!(parse_epub_options_json(Some("{bad json")).is_err());
}

#[cfg(feature = "cli")]
mod cli_epub_tests {
    use std::{fs, process::Command};

    use super::{TINY_PNG, unpack_and_validate_epub_zip};

    fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cli_publishes_markdown_tech_book_and_vertical_ja_project_without_fonts() {
        let bin = env!("CARGO_BIN_EXE_sorane-typeset");
        let dir = unique_temp_dir("sorane-cli-epub");

        // 1. Single Markdown technical book with local PNG image, cover, code block, and footnote.
        let fig_path = dir.join("diagram.png");
        fs::write(&fig_path, TINY_PNG).unwrap();
        let cover_path = dir.join("cover.png");
        fs::write(&cover_path, TINY_PNG).unwrap();
        let md_path = dir.join("guide.md");
        fs::write(
            &md_path,
            r#"---
title: Rust CLI Guide
author: Sorane Dev
lang: en
---

# Rust CLI Guide

A practical note[^1].

```rust
fn add(a: i32, b: i32) -> i32 { a + b }
```

![System Diagram](diagram.png)

[^1]: Works without loading fonts!
"#,
        )
        .unwrap();

        let tech_epub_path = dir.join("guide.epub");
        let status = Command::new(bin)
            .arg(&md_path)
            .arg("--highlight")
            .arg("--cover")
            .arg(&cover_path)
            .arg("--publisher")
            .arg("Sorane Docs")
            .arg("-o")
            .arg(&tech_epub_path)
            .output()
            .expect("run sorane-typeset CLI for tech EPUB");
        assert!(
            status.status.success(),
            "CLI tech EPUB failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        let tech_bytes = fs::read(&tech_epub_path).unwrap();
        let tech_files = unpack_and_validate_epub_zip(&tech_bytes);
        let tech_opf = std::str::from_utf8(&tech_files["OEBPS/package.opf"]).unwrap();
        assert!(tech_opf.contains("page-progression-direction=\"ltr\""));
        assert!(tech_opf.contains("<dc:title>Rust CLI Guide</dc:title>"));
        assert!(tech_opf.contains("<dc:publisher>Sorane Docs</dc:publisher>"));
        assert!(tech_opf.contains("properties=\"cover-image\""));
        let tech_nav = std::str::from_utf8(&tech_files["OEBPS/nav.xhtml"]).unwrap();
        assert!(tech_nav.contains("class=\"hltr\""));
        assert!(
            tech_files
                .keys()
                .any(|k| k.starts_with("OEBPS/images/img-")),
            "local Markdown image must be packaged into OEBPS/images/"
        );

        // 2. Multi-chapter Japanese vertical sorane-mark.toml project.
        let proj_dir = dir.join("ja-book");
        fs::create_dir_all(&proj_dir).unwrap();
        fs::write(
            proj_dir.join("sorane-mark.toml"),
            r#"
[publication]
title = "縦書き小説サンプル"
author = "空音太郎"
lang = "ja"
writing_mode = "vertical"
allow_safe_html = true
entries = ["ch01.md", "ch02.md"]
"#,
        )
        .unwrap();
        fs::write(
            proj_dir.join("ch01.md"),
            "# 第一話　夜明け\n\n<ruby>吾輩<rt>わがはい</rt></ruby>は<span class=\"tcy\">10</span>年ぶりに帰郷した。\n",
        )
        .unwrap();
        fs::write(
            proj_dir.join("ch02.md"),
            "# 第二話　旅立ち\n\n詳細は[第一話](ch01.md)を参照。\n",
        )
        .unwrap();

        let ja_epub_path = dir.join("vertical.epub");
        let status2 = Command::new(bin)
            .arg(&proj_dir)
            .arg("-o")
            .arg(&ja_epub_path)
            .output()
            .expect("run sorane-typeset CLI for vertical Japanese EPUB");
        assert!(
            status2.status.success(),
            "CLI vertical EPUB failed: {}",
            String::from_utf8_lossy(&status2.stderr)
        );
        let ja_bytes = fs::read(&ja_epub_path).unwrap();
        let ja_files = unpack_and_validate_epub_zip(&ja_bytes);
        let ja_opf = std::str::from_utf8(&ja_files["OEBPS/package.opf"]).unwrap();
        assert!(ja_opf.contains("page-progression-direction=\"rtl\""));
        assert!(ja_opf.contains("<meta name=\"primary-writing-mode\" content=\"vertical-rl\"/>"));
        assert!(ja_opf.contains("<dc:title>縦書き小説サンプル</dc:title>"));
        assert!(ja_opf.contains("<dc:creator>空音太郎</dc:creator>"));
        let ch2_xhtml = std::str::from_utf8(&ja_files["OEBPS/text/ch002.xhtml"]).unwrap();
        assert!(ch2_xhtml.contains("class=\"vrtl\""));
        assert!(ch2_xhtml.contains("href=\"ch001.xhtml\""));

        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn epub_migrates_table_align_and_converts_svg_foreign_objects() {
    use base64::Engine as _;

    let svg = concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 80">"#,
        r#"<g><foreignObject width="120" height="42">"#,
        r#"<div xmlns="http://www.w3.org/1999/xhtml" style="text-align: center;">"#,
        r#"<span class="nodeLabel"><p>Unicode 符号列<br/>(IVS / lang 含む)</p></span>"#,
        r#"</div></foreignObject></g></svg>"#
    );
    let svg_b64 = base64::engine::general_purpose::STANDARD.encode(svg.as_bytes());
    let html = format!(
        concat!(
            "<!DOCTYPE html><html lang=\"ja\"><head><title>Table &amp; SVG</title></head><body>",
            "<h1>テスト</h1>",
            "<table align=\"center\"><thead><tr><th align=\"right\">値</th><th align=\"LEFT\">名</th></tr></thead>",
            "<tbody><tr><td align=\"center\" style=\"color: red;\">42</td><td align=\"justify\">説明</td></tr></tbody></table>",
            "<figure><img src=\"data:image/svg+xml;base64,{svg_b64}\" alt=\"flow\"/></figure>",
            "</body></html>"
        ),
        svg_b64 = svg_b64
    );

    let epub_bytes = render_html_to_epub(&html, &[], &EpubOptions::default()).unwrap();
    let files = unpack_and_validate_epub_zip(&epub_bytes);

    let ch1 = std::str::from_utf8(&files["OEBPS/text/ch001.xhtml"]).unwrap();
    assert!(
        !ch1.contains(" align="),
        "obsolete align attribute leaked: {ch1}"
    );
    assert!(
        ch1.contains("style=\"margin-left: auto; margin-right: auto\""),
        "{ch1}"
    );
    assert!(ch1.contains("style=\"text-align: right\""), "{ch1}");
    assert!(ch1.contains("style=\"text-align: left\""), "{ch1}");
    assert!(
        ch1.contains("style=\"text-align: center; color: red;\""),
        "{ch1}"
    );
    assert!(ch1.contains("style=\"text-align: justify\""), "{ch1}");

    let (svg_name, svg_bytes) = files
        .iter()
        .find(|(k, _)| k.starts_with("OEBPS/images/img-") && k.ends_with(".svg"))
        .expect("SVG data URI should be extracted to OEBPS/images/");
    let svg_out = std::str::from_utf8(svg_bytes).unwrap();
    assert!(
        !svg_out.contains("<foreignObject") && !svg_out.contains("<foreignobject"),
        "{svg_name} still contains foreignObject: {svg_out}"
    );
    assert!(
        !svg_out.contains("<p>") && !svg_out.contains("</p>"),
        "{svg_name} still contains <p>: {svg_out}"
    );
    assert!(svg_out.contains("<text "), "{svg_out}");
    assert!(svg_out.contains("<tspan "), "{svg_out}");
    assert!(svg_out.contains("Unicode 符号列"), "{svg_out}");
    assert!(svg_out.contains("(IVS / lang 含む)"), "{svg_out}");
}
