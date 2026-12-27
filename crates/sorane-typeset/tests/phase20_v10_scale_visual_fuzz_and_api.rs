// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 20 (v0.9.0–v1.0.0) scalability, automated visual regression, fuzzing resilience, and API
//! stability tests:
//! - WS1: 300+ page long-book scalability (indexed CSS cascade, O(1) speculative snapshots,
//!   convergence, and deterministic PDF serialization)
//! - WS2: `hayro` automated visual regression & raster geometry audit across 6 canonical archetypes
//! - WS3: Deterministic seeded adversarial fuzzing (deep nesting, pathological CSS, huge spans,
//!   extreme BiDi/Unicode, unbreakable words, corrupted font containers)
//! - WS4: Stable v1.0 Rust API / `FragmentTree` IR schema / `@sorane/typeset` JSON options contract

use std::{fs, sync::Arc};

use base64::Engine as _;
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    ENGINE_VERSION, IR_SCHEMA_VERSION, TypesetError,
    bidi::{apply_bidi_mirroring, resolve_bidi_levels, split_bidi_runs},
    css::parse_stylesheet,
    font::{FontBundle, FontRole},
    layout::paginate_document,
    math::parse_mathml_xml,
    pdf::{PdfOptions, PdfStandard, render_pdf},
    prepare_document, render_html_to_pdf,
    wasm::parse_pdf_options_json,
};

fn load_system_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let regular = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
        .expect("DejaVuSans.ttf installed");
    bundle
        .add_font(FontRole::Regular, regular.clone(), 0)
        .unwrap();
    let bold = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf").unwrap_or(regular);
    bundle.add_font(FontRole::Bold, bold, 0).unwrap();
    if let Ok(ja) = fs::read("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf") {
        bundle.add_font(FontRole::CjkFallback, ja, 0).unwrap();
    }
    bundle
}

fn build_minimal_cmyk_icc_profile() -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = 2;
    icc[9] = 0x10;
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

fn rasterize_page(pdf_bytes: &[u8], page_index: usize, scale: f32) -> hayro::vello_cpu::Pixmap {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    render(&pages[page_index], &cache, &interp, &rs, &ps)
}

fn fnv1a_pixmap_hash(pixmap: &hayro::vello_cpu::Pixmap) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for px in pixmap.data() {
        for b in [px.r, px.g, px.b, px.a] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn ink_ratio(pixmap: &hayro::vello_cpu::Pixmap) -> f32 {
    let total = pixmap.data().len().max(1);
    let non_white = pixmap
        .data()
        .iter()
        .filter(|px| px.r < 248 || px.g < 248 || px.b < 248)
        .count();
    non_white as f32 / total as f32
}

fn border_ink_pixels(pixmap: &hayro::vello_cpu::Pixmap, border_px: usize) -> usize {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    let data = pixmap.data();
    let mut count = 0usize;
    for y in 0..h {
        for x in 0..w {
            if x < border_px || x + border_px >= w || y < border_px || y + border_px >= h {
                let px = data[y * w + x];
                if px.r < 248 || px.g < 248 || px.b < 248 {
                    count += 1;
                }
            }
        }
    }
    count
}

#[test]
fn v10_long_book_300_plus_pages_scale_and_determinism() {
    let fonts = load_system_fonts();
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

    let doc = prepare_document(&html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    assert!(
        tree.pages.len() >= 300,
        "expected >= 300 pages for long-book scale test, got {}",
        tree.pages.len()
    );
    assert!(
        tree.convergence.converged,
        "300+ page book with TOC + counter(pages) + index must converge"
    );

    let opts = PdfOptions {
        title: Some("Comprehensive Systems Manual".to_owned()),
        lang: Some("en".to_owned()),
        ..Default::default()
    };
    let pdf_bytes = render_pdf(&tree, &fonts, &opts).unwrap();
    let parsed = Pdf::new(Arc::new(pdf_bytes)).expect("valid 300+ page PDF");
    assert_eq!(parsed.pages().len(), tree.pages.len());

    // Confirm selector index + O(1) undo determinism across two independent runs on a multi-chapter slice.
    let slice_doc_a = prepare_document(&html[..html.len().min(32_000)], &[]);
    let slice_doc_b = prepare_document(&html[..html.len().min(32_000)], &[]);
    let tree_a = paginate_document(&slice_doc_a, &fonts).unwrap();
    let tree_b = paginate_document(&slice_doc_b, &fonts).unwrap();
    assert_eq!(
        tree_a, tree_b,
        "FragmentTree must be deterministically identical"
    );
}

#[test]
fn v10_hayro_visual_regression_and_raster_audit_suite() {
    let fonts = load_system_fonts();
    let cmyk_icc = build_minimal_cmyk_icc_profile();

    struct Archetype<'a> {
        name: &'a str,
        html: &'a str,
        opts: PdfOptions,
        check_clean_border: bool,
    }

    let archetypes = [
        Archetype {
            name: "horizontal-book",
            html: r#"<!doctype html><html lang="en"><head><style>
              @page { size: A5; margin: 18mm; }
              .box { border: 1pt dashed #456; border-radius: 6pt 2pt; padding: 8pt; background: linear-gradient(90deg, #eef3fa, #dce6f5); }
              .fn { float: footnote; }
            </style></head><body>
              <h1>Visual Audit: Horizontal</h1>
              <div class="box"><p>Styled box with footnote<span class="fn">Audited footnote text.</span></p></div>
              <ul><li>Item Alpha</li><li>Item Beta</li></ul>
            </body></html>"#,
            opts: PdfOptions::default(),
            check_clean_border: true,
        },
        Archetype {
            name: "vertical-rl-japanese",
            html: r#"<!doctype html><html lang="ja"><head><style>
              @page { size: A5; margin: 18mm; }
              html { writing-mode: vertical-rl; }
              .tcy { text-combine-upright: all; }
              .em { text-emphasis: filled dot; }
            </style></head><body>
              <h1>縦書き組版監査</h1>
              <p><ruby>日本語<rt>にほんご</rt></ruby>の<span class="em">縦書き</span>は令和<span class="tcy">8</span>年に検証された。</p>
            </body></html>"#,
            opts: PdfOptions::default(),
            check_clean_border: true,
        },
        Archetype {
            name: "mathml-2d",
            html: r#"<!doctype html><html lang="en"><head><style>
              @page { size: A5; margin: 18mm; }
            </style></head><body>
              <h2>Quadratic Formula</h2>
              <math display="block">
                <mi>x</mi><mo>=</mo>
                <mfrac>
                  <mrow><mo>-</mo><mi>b</mi><mo>&#x00B1;</mo><msqrt><mrow><msup><mi>b</mi><mn>2</mn></msup><mo>-</mo><mn>4</mn><mi>a</mi><mi>c</mi></mrow></msqrt></mrow>
                  <mrow><mn>2</mn><mi>a</mi></mrow>
                </mfrac>
              </math>
            </body></html>"#,
            opts: PdfOptions::default(),
            check_clean_border: true,
        },
        Archetype {
            name: "commercial-pdfx4-bleed-marks",
            html: r#"<!doctype html><html lang="en"><head><style>
              @page { size: A5; margin: 16mm; bleed: 3mm; marks: crop cross; }
              h1 { color: device-cmyk(0.85, 0.25, 0.0, 0.1); }
              p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
            </style></head><body>
              <h1>PDF/X-4 Prepress Proof</h1>
              <p>Verified with crop marks, registration targets, and CMYK OutputIntent.</p>
            </body></html>"#,
            opts: PdfOptions {
                title: Some("Prepress Visual Audit".to_owned()),
                lang: Some("en".to_owned()),
                standard: PdfStandard::PdfX4,
                cmyk_profile: Some(cmyk_icc),
                output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
                ..Default::default()
            },
            check_clean_border: false,
        },
        Archetype {
            name: "balanced-columns-and-float",
            html: r#"<!doctype html><html lang="en"><head><style>
              @page { size: A5; margin: 18mm; }
              .cols { column-count: 2; column-gap: 14pt; column-fill: balance; column-rule: 0.5pt solid #999; }
              .fl { float: left; width: 45pt; border: 0.75pt solid #336; padding: 4pt; }
            </style></head><body>
              <div class="fl">Float</div>
              <p>Wraparound body text flowing cleanly beside an inline left float box.</p>
              <div style="clear: both;" class="cols">
                <p>Balanced column one text with deterministic binary-search height equalization.</p>
                <p>Balanced column two text verifying clean separation and column rule rendering.</p>
              </div>
            </body></html>"#,
            opts: PdfOptions::default(),
            check_clean_border: true,
        },
        Archetype {
            name: "bidi-rtl-arabic-hebrew",
            html: r#"<!doctype html><html lang="ar"><head><style>
              @page { size: A5; margin: 18mm; }
            </style></head><body>
              <p dir="rtl">مرحبا بالعالم 2026 (تجربة)</p>
              <p dir="rtl">שלום עולם 123</p>
            </body></html>"#,
            opts: PdfOptions::default(),
            check_clean_border: true,
        },
    ];

    for arch in &archetypes {
        let (_t1, pdf1) = render_html_to_pdf(arch.html, &[], &fonts, &arch.opts).unwrap();
        let (_t2, pdf2) = render_html_to_pdf(arch.html, &[], &fonts, &arch.opts).unwrap();
        assert_eq!(
            pdf1, pdf2,
            "archetype {} must produce deterministic PDF",
            arch.name
        );

        let px1 = rasterize_page(&pdf1, 0, 1.0);
        let px2 = rasterize_page(&pdf2, 0, 1.0);
        let h1 = fnv1a_pixmap_hash(&px1);
        let h2 = fnv1a_pixmap_hash(&px2);
        assert_eq!(
            h1, h2,
            "archetype {} must produce pixel-identical rasters",
            arch.name
        );

        let ratio = ink_ratio(&px1);
        assert!(
            (0.001..0.60).contains(&ratio),
            "archetype {} ink ratio {ratio:.4} out of expected non-blank bounds",
            arch.name
        );
        if arch.check_clean_border {
            let stray = border_ink_pixels(&px1, 2);
            assert_eq!(
                stray, 0,
                "archetype {} leaked {stray} ink pixels onto outer 2px trim edge",
                arch.name
            );
        }
    }
}

/// Minimal deterministic xorshift64 PRNG for zero-dependency fuzzing.
struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn gen_range(&mut self, max: usize) -> usize {
        (self.next_u64() as usize) % max.max(1)
    }
}

#[test]
fn v10_adversarial_fuzzing_and_boundary_resilience() {
    let fonts = load_system_fonts();

    // 1. Deeply nested HTML / spans / tables / ruby / math (500 levels) must never stack-overflow.
    for tag in ["div", "span", "ruby", "math"] {
        let mut deep = String::from("<!doctype html><html><body>");
        for _ in 0..500 {
            deep.push('<');
            deep.push_str(tag);
            deep.push('>');
        }
        deep.push_str("core");
        for _ in 0..500 {
            deep.push_str("</");
            deep.push_str(tag);
            deep.push('>');
        }
        deep.push_str("</body></html>");
        let doc = prepare_document(&deep, &[]);
        let tree = paginate_document(&doc, &fonts).unwrap();
        let pdf = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    // 2. Pathological CSS (cyclic vars, giant lengths, malformed gradients/counters, huge table spans).
    let adversarial_html = r#"<!doctype html><html><head><style>
      :root { --a: var(--b); --b: var(--a); --huge: 999999pt; }
      @page { size: 0pt 0pt; margin: -50pt 9999pt; }
      @counter-style broken { system: extends broken; symbols: ; }
      .cyc {
        font-size: var(--a, 12pt);
        width: calc(var(--a) + 10pt / 0);
        border-radius: 99999pt 99999pt;
        border-style: double;
        column-count: 999;
        background-image: linear-gradient(not-an-angle, #zzzzzz, );
        font-variation-settings: "wght" NaN, "ab" 10, "opsz" -99999;
      }
      .pretty { text-wrap: pretty; width: 20pt; }
      .bal { text-wrap: balance; width: 15pt; }
    </style></head><body>
      <div class="cyc"><p>Cyclic CSS resilience test.</p></div>
      <table><tr><td colspan="65535" rowspan="65535">Clamped Span Cell</td></tr></table>
      <p class="pretty">AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA</p>
      <p class="bal">BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB</p>
    </body></html>"#;
    let (_tree, pdf) =
        render_html_to_pdf(adversarial_html, &[], &fonts, &PdfOptions::default()).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));

    // 3. Seeded fuzzing over 40 mutated HTML + CSS + MathML + BiDi payloads.
    let mut rng = XorShift64(0x5041_4745_534F_5241);
    let tokens = [
        "<p>",
        "</p>",
        "<div style=\"float:left;column-count:3;\">",
        "</div>",
        "<span dir=\"rtl\" lang=\"ar\">مرحبا (2026)</span>",
        "<span data-index=\"Term\" data-index-sub=\"Sub\">idx</span>",
        "<span style=\"float:footnote(alt)\">note</span>",
        "<ruby>漢字<rt>かんじ</rt><rtc>注</rtc></ruby>",
        "<math><mfrac><mi>x</mi><msqrt><mn>2</mn></msqrt></mfrac></math>",
        "<table><tr><td colspan=\"9999\">cell</td></tr></table>",
        "<hr class=\"sorane-pagebreak\">",
        "日本語、。！？（）「」",
        "שלום World 12345 ",
        "\u{200B}\u{00AD}\u{FEFF}\u{0301}",
        "supercalifragilisticexpialidocious ",
    ];
    for case_idx in 0..40 {
        let mut html = String::from("<!doctype html><html><head><style>");
        let css_samples = [
            "p { text-wrap: pretty; hyphens: auto; }",
            "div { break-inside: avoid; position: relative; left: 5pt; }",
            "body { direction: rtl; unicode-bidi: plaintext; }",
            "@page { size: A5; margin: 12mm; }",
        ];
        html.push_str(css_samples[case_idx % css_samples.len()]);
        html.push_str("</style></head><body>");
        let count = 10 + rng.gen_range(25);
        for _ in 0..count {
            html.push_str(tokens[rng.gen_range(tokens.len())]);
        }
        html.push_str("<section role=\"doc-index\"></section></body></html>");

        let _ = parse_stylesheet(&html);
        let _ = parse_mathml_xml(&html);
        let _ = resolve_bidi_levels(&html, case_idx % 2 == 1, None);
        let _ = split_bidi_runs(&html, case_idx % 2 == 1, None);
        let _ = apply_bidi_mirroring(&html);

        let doc = prepare_document(&html, &[]);
        let tree = paginate_document(&doc, &fonts).unwrap();
        let pdf = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
        assert!(
            pdf.starts_with(b"%PDF-"),
            "fuzz case {case_idx} must produce PDF"
        );
    }

    // 4. Corrupted / truncated TTF, OTF, WOFF, WOFF2 font buffers must return FontLoad errors cleanly.
    let mut dummy_fonts = FontBundle::new();
    let corrupt_headers: &[&[u8]] = &[
        b"",
        b"\x00\x01\x00\x00",
        b"OTTO\x00\x10\x00\x00",
        b"wOFF\x00\x01\x00\x00\x00\x00\x00\x20",
        b"wOF2\x00\x01\x00\x00\x00\x00\x00\x20",
        b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff",
    ];
    for (idx, hdr) in corrupt_headers.iter().enumerate() {
        let mut buf = hdr.to_vec();
        for _ in 0..(idx * 17) {
            buf.push((rng.next_u64() & 0xff) as u8);
        }
        let err = dummy_fonts.add_font(FontRole::Regular, buf, 0);
        assert!(
            matches!(err, Err(TypesetError::FontLoad(_))),
            "corrupted font payload #{idx} must return TypesetError::FontLoad"
        );
    }
}

#[test]
fn v10_api_ir_schema_and_wasm_options_contract() {
    assert_eq!(IR_SCHEMA_VERSION, 1);
    assert!(!ENGINE_VERSION.is_empty());

    let icc = build_minimal_cmyk_icc_profile();
    let icc_b64 = base64::engine::general_purpose::STANDARD.encode(&icc);
    let json = format!(
        r#"{{"title":"Spec","lang":"ja","tagged":true,"standard":"pdf-x4","enable_links":true,"output_intent_name":"FOGRA39","cmyk_profile_base64":"{icc_b64}"}}"#
    );
    let parsed = parse_pdf_options_json(Some(&json)).unwrap();
    assert_eq!(parsed.standard, PdfStandard::PdfX4);
    assert_eq!(parsed.output_intent_name.as_deref(), Some("FOGRA39"));
    assert_eq!(parsed.cmyk_profile.as_deref(), Some(icc.as_slice()));

    let bad_b64 = r#"{"standard":"pdf-x4","cmyk_profile_base64":"!!!not-base64!!!"}"#;
    assert!(
        parse_pdf_options_json(Some(bad_b64)).is_err(),
        "malformed cmyk_profile_base64 must return a clear error"
    );

    let fonts = load_system_fonts();
    let doc = prepare_document(
        "<!doctype html><html><body><h1>IR v1</h1></body></html>",
        &[],
    );
    let tree = paginate_document(&doc, &fonts).unwrap();
    let ir_json: serde_json::Value = serde_json::to_value(&tree).unwrap();
    assert!(ir_json.get("pages").and_then(|v| v.as_array()).is_some());
    assert!(ir_json.get("outlines").and_then(|v| v.as_array()).is_some());
    assert!(ir_json.get("anchors").and_then(|v| v.as_object()).is_some());
    assert!(
        ir_json
            .get("convergence")
            .and_then(|v| v.get("converged"))
            .and_then(|v| v.as_bool())
            == Some(true)
    );
}
