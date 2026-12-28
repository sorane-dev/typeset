// SPDX-License-Identifier: MIT OR Apache-2.0

//! Deterministic corpus performance baseline benchmark for `sorane-typeset`.
//!
//! Measures `prepare_document`, `paginate_document`, `render_pdf`, convergence passes,
//! page count, and PDF size across three representative pure-HTML workloads:
//! 1. `horizontal-book` — technical manual with headings, TOC, table, list, MathML, footnotes
//! 2. `vertical-ja-book` — vertical Japanese book with ruby, tate-chu-yoko, IVS, emphasis marks
//! 3. `long-book-300p` — 300+ page book with running headers, callouts, footnotes, and 2-col index
//!
//! Usage:
//!   cargo run --release --locked -p sorane-typeset --example bench_corpus
//!   cargo run --release --locked -p sorane-typeset --example bench_corpus -- --json

#![forbid(unsafe_code)]

use std::{env, fs, time::Instant};

use serde::Serialize;
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::paginate_document,
    pdf::{PdfOptions, render_pdf},
    prepare_document,
};

#[derive(Debug, Serialize)]
struct WorkloadMetrics {
    name: &'static str,
    pages: usize,
    convergence_passes: usize,
    converged: bool,
    prepare_ms: f64,
    paginate_ms: f64,
    pdf_ms: f64,
    total_ms: f64,
    pdf_bytes: usize,
}

#[derive(Debug, Serialize)]
struct BenchReport {
    engine_version: &'static str,
    ir_schema_version: u32,
    workloads: Vec<WorkloadMetrics>,
}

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
            FontRole::Italic,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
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
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed to read font {path}: {e}"));
        bundle
            .add_font(role, bytes, 0)
            .unwrap_or_else(|e| panic!("failed to load font {path}: {e}"));
    }
    bundle
}

fn horizontal_book_html() -> String {
    let mut html = String::with_capacity(64 * 1024);
    html.push_str(
        r#"<!doctype html><html lang="en"><head><style>
        @page {
            size: A4;
            margin: 18mm 16mm;
            @top-center { content: string(chapter); font-size: 8pt; color: #555; }
            @bottom-center { content: counter(page) " / " counter(pages); font-size: 8pt; }
        }
        h2 { string-set: chapter content(); font-size: 14pt; }
        table { border-collapse: collapse; width: 100%; margin: 8pt 0; }
        th, td { border: 0.5pt solid #889; padding: 3pt 5pt; }
        blockquote { border-left: 3pt solid #2b6cb0; padding-left: 8pt; margin: 8pt 0; }
        .fn { float: footnote; }
        a.toc::after { content: leader('.') target-counter(attr(href url), page); }
        </style></head><body>
        <h1>Horizontal Technical Manual</h1>
        <nav role="doc-toc"><ul>"#,
    );
    for ch in 1..=8 {
        html.push_str(&format!(
            r##"<li><a class="toc" href="#h-ch-{ch}">Chapter {ch}</a></li>"##
        ));
    }
    html.push_str("</ul></nav>");
    for ch in 1..=8 {
        html.push_str(&format!(
            r#"<section><h2 id="h-ch-{ch}">Chapter {ch}: Layout Architecture</h2>
            <p>Deterministic pagination transforms structured HTML and CSS Paged Media into byte-identical PDF output.<span class="fn">Footnote for technical chapter {ch}.</span></p>
            <blockquote><p>Key invariant: identical inputs and font bytes produce identical fragment trees and PDF streams.</p></blockquote>
            <table><thead><tr><th>Metric</th><th>Target</th></tr></thead>
            <tbody><tr><td>Determinism</td><td>Byte-identical</td></tr><tr><td>Unsafe code</td><td>Forbidden</td></tr></tbody></table>
            <math display="block"><mi>x</mi><mo>=</mo><mfrac><mrow><mo>-</mo><mi>b</mi><mo>&#x00B1;</mo><msqrt><mrow><msup><mi>b</mi><mn>2</mn></msup><mo>-</mo><mn>4</mn><mi>a</mi><mi>c</mi></mrow></msqrt></mrow><mrow><mn>2</mn><mi>a</mi></mrow></mfrac></math>
            </section>"#
        ));
    }
    html.push_str("</body></html>");
    html
}

fn vertical_ja_book_html() -> String {
    let mut html = String::with_capacity(64 * 1024);
    html.push_str(
        r#"<!doctype html><html lang="ja"><head><style>
        @page { size: JIS-B5; margin: 18mm 16mm; }
        html { writing-mode: vertical-rl; line-break: strict; }
        h2 { font-size: 14pt; }
        .tcy { text-combine-upright: all; }
        .em { text-emphasis: filled dot; }
        </style></head><body>
        <h1>縦書き組版ベンチマーク</h1>"#,
    );
    for ch in 1..=12 {
        html.push_str(&format!(
            r#"<section><h2>第{ch}章 <ruby>組版<rt>くみはん</rt></ruby>と<ruby>禁則<rt>きんそく</rt></ruby></h2>
            <p>令和<span class="tcy">8</span>年、<span class="em">縦書き日本語組版</span>の性能と決定論を検証する。葛&#xE0100;飾区と渡邉&#xE0100;の異体字シーケンスを保持したまま、約物詰め・ぶら下げ・ルビ配置を安定的に反復実行する。</p>
            <p>連続する句読点や括弧（「テスト」。）においても、行頭・行末の禁則処理と均等割付が一貫して動作することを確認する。</p>
            </section>"#
        ));
    }
    html.push_str("</body></html>");
    html
}

fn long_book_300p_html() -> String {
    let mut html = String::with_capacity(256 * 1024);
    html.push_str(
        r#"<!doctype html><html lang="en"><head><style>
        @page {
            size: A5;
            margin: 18mm 16mm;
            @top-center { content: string(chapter); font-size: 8pt; color: #555; }
            @bottom-center { content: counter(page) " / " counter(pages); font-size: 8pt; }
        }
        h2 { break-before: page; string-set: chapter content(); font-size: 14pt; }
        .callout { break-inside: avoid; border: 0.75pt solid #889; padding: 6pt; margin: 8pt 0; background: #f5f7fa; }
        .fn { float: footnote; }
        a.toc-link::after { content: leader('.') target-counter(attr(href url), page); }
        </style></head><body>
        <h1>Comprehensive Systems Manual</h1>
        <nav role="doc-toc"><ul>"#,
    );
    for ch in 1..=65 {
        html.push_str(&format!(
            r##"<li><a class="toc-link" href="#ch-{ch}">Chapter {ch}</a></li>"##
        ));
    }
    html.push_str("</ul></nav>");
    let filler = "Deterministic pagination engines preserve identical glyph coordinates, line breaks, and page counts across native binaries and WebAssembly targets without external browser processes. ";
    for ch in 1..=65 {
        html.push_str(&format!(
            r#"<section><h2 id="ch-{ch}">Chapter {ch}: Architecture Notes</h2>"#
        ));
        for sec in 1..=9 {
            html.push_str(&format!(
                r#"<p>Section {ch}.{sec}: <span data-index="Pagination" data-index-sub="Chapter {ch}">{filler}</span>{filler}{filler}</p>"#
            ));
            if sec == 3 {
                html.push_str(&format!(
                    r#"<div class="callout" id="note-{ch}-{sec}"><p>Callout {ch}.{sec}: Keep-together box verified under O(1) speculative snapshot undo.<span class="fn">Footnote for chapter {ch}.</span></p></div>"#
                ));
            }
        }
        html.push_str("</section>");
    }
    html.push_str(
        r#"<section role="doc-index" style="break-before: page; column-count: 2;"><h2>Index</h2></section></body></html>"#,
    );
    html
}

fn measure(
    name: &'static str,
    html: &str,
    fonts: &FontBundle,
    title: &str,
    lang: &str,
) -> WorkloadMetrics {
    let t0 = Instant::now();
    let doc = prepare_document(html, &[]);
    let t1 = Instant::now();
    let tree = paginate_document(&doc, fonts).expect("paginate workload");
    let t2 = Instant::now();
    let opts = PdfOptions {
        title: Some(title.to_owned()),
        lang: Some(lang.to_owned()),
        ..Default::default()
    };
    let pdf = render_pdf(&tree, fonts, &opts).expect("render PDF workload");
    let t3 = Instant::now();

    let prepare_ms = (t1 - t0).as_secs_f64() * 1000.0;
    let paginate_ms = (t2 - t1).as_secs_f64() * 1000.0;
    let pdf_ms = (t3 - t2).as_secs_f64() * 1000.0;
    WorkloadMetrics {
        name,
        pages: tree.pages.len(),
        convergence_passes: tree.convergence.passes,
        converged: tree.convergence.converged,
        prepare_ms,
        paginate_ms,
        pdf_ms,
        total_ms: prepare_ms + paginate_ms + pdf_ms,
        pdf_bytes: pdf.len(),
    }
}

fn main() {
    let json_mode = env::args().any(|a| a == "--json");
    let fonts = load_fonts();

    let workloads = vec![
        measure(
            "horizontal-book",
            &horizontal_book_html(),
            &fonts,
            "Horizontal Technical Manual",
            "en",
        ),
        measure(
            "vertical-ja-book",
            &vertical_ja_book_html(),
            &fonts,
            "縦書き組版ベンチマーク",
            "ja",
        ),
        measure(
            "long-book-300p",
            &long_book_300p_html(),
            &fonts,
            "Comprehensive Systems Manual",
            "en",
        ),
    ];

    if json_mode {
        let report = BenchReport {
            engine_version: sorane_typeset::ENGINE_VERSION,
            ir_schema_version: sorane_typeset::IR_SCHEMA_VERSION,
            workloads,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize benchmark JSON")
        );
    } else {
        println!(
            "sorane-typeset {} (IR v{}) corpus benchmark",
            sorane_typeset::ENGINE_VERSION,
            sorane_typeset::IR_SCHEMA_VERSION
        );
        println!(
            "{:<18} {:>6} {:>6} {:>9} {:>10} {:>9} {:>10} {:>10}",
            "workload", "pages", "pass", "prep(ms)", "page(ms)", "pdf(ms)", "total(ms)", "bytes"
        );
        for w in workloads {
            println!(
                "{:<18} {:>6} {:>6} {:>9.2} {:>10.2} {:>9.2} {:>10.2} {:>10}",
                w.name,
                w.pages,
                w.convergence_passes,
                w.prepare_ms,
                w.paginate_ms,
                w.pdf_ms,
                w.total_ms,
                w.pdf_bytes
            );
        }
    }
}
