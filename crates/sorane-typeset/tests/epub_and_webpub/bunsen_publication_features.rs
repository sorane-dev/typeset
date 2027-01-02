// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for publication-grade font & Markdown enhancements:
//! - Multi-face OTC/TTC collection loading (`add_font_collection`, `add_named_font_collection`, `Arc` sharing)
//! - Variable Font bold/regular matching (`supports_bold_style` / `find_family_match`)
//! - OpenType `locl` language tag propagation (`shape_run_full_lang`, `ShapeCacheKey.lang`)
//! - Missing glyph (`.notdef`) preflight audit (`FragmentTree::audit_missing_glyphs`, CLI `--audit-glyphs` / `--fail-on-missing-glyphs`)
//! - Chapter-relative cross-chapter `.md` link rewriting in `combine_webpub_chapters`
//! - Markdown standalone figure caption promotion and `{width=...}` image attributes

use std::{fs, sync::Arc};

use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::paginate_document,
    prepare_document,
    webpub::{WebPubLink, WebPubManifest, combine_webpub_chapters},
};

fn dejavu_sans_bytes() -> Vec<u8> {
    fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").expect("DejaVuSans.ttf installed")
}

#[test]
fn add_font_collection_shares_backing_arc_and_registers_all_faces() {
    let mut bundle = FontBundle::new();
    let single_ids = bundle
        .add_font_collection(FontRole::Regular, dejavu_sans_bytes())
        .expect("single-face TTF loads as 1-face collection");
    assert_eq!(single_ids.len(), 1);

    if let Ok(ttc_bytes) = fs::read("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc") {
        let ids = bundle
            .add_named_font_collection("PanCJK", 400, false, ttc_bytes)
            .expect("multi-face TTC loads all faces");
        assert!(
            ids.len() >= 2,
            "expected multi-face TTC to register >= 2 faces, got {}",
            ids.len()
        );
        let faces = bundle.faces();
        let first_data = &faces[ids[0].0].data;
        for (expected_idx, id) in ids.iter().enumerate() {
            let entry = &faces[id.0];
            assert_eq!(entry.face_index, expected_idx as u32);
            assert_eq!(entry.family.as_deref(), Some("pancjk"));
            assert!(
                Arc::ptr_eq(first_data, &entry.data),
                "collection faces must share one Arc<Vec<u8>>"
            );
        }
    }
}

#[test]
fn variable_font_matches_bold_family_selection() {
    let vf_path = "/home/antigravity/fonts/bunsen-mincho/BunsenMincho-v0.24.0/BunsenMincho-VF.otc";
    let Ok(vf_bytes) = fs::read(vf_path) else {
        return;
    };
    let mut bundle = FontBundle::new();
    // Register a static bold fallback first so any failed Variable Font bold match would pick it.
    let static_bold = bundle
        .add_font(FontRole::Bold, dejavu_sans_bytes(), 0)
        .unwrap();
    let vf_ids = bundle
        .add_named_font_collection("文選明朝", 400, false, vf_bytes)
        .expect("BunsenMincho-VF.otc should load all faces");
    assert!(
        vf_ids.len() >= 2,
        "expected MJ + GJ faces in BunsenMincho-VF.otc"
    );
    assert!(bundle.faces()[vf_ids[0].0].supports_bold_style(false));
    assert!(bundle.faces()[vf_ids[0].0].supports_bold_style(true));

    let chosen_bold = bundle
        .select_font_for_char_family('漢', Some("文選明朝"), true, false, false)
        .expect("bold kanji should resolve");
    assert_ne!(chosen_bold, static_bold);
    assert!(
        vf_ids.contains(&chosen_bold),
        "bold kanji should stay on Variable Font 文選明朝 instead of falling back"
    );
}

#[test]
fn locl_language_tag_is_propagated_and_cached_distinctly() {
    let mut bundle = FontBundle::new();
    let fid = bundle
        .add_font(FontRole::Regular, dejavu_sans_bytes(), 0)
        .unwrap();
    let (_, misses_0) = bundle.cache_stats();
    let run_ja = bundle.shape_run_full_lang(fid, "Hello", 12.0, false, &[], &[], Some("ja"));
    let (_, misses_1) = bundle.cache_stats();
    let run_en = bundle.shape_run_full_lang(fid, "Hello", 12.0, false, &[], &[], Some("en"));
    let (_, misses_2) = bundle.cache_stats();
    let run_ja_hit = bundle.shape_run_full_lang(fid, "Hello", 12.0, false, &[], &[], Some("JA"));
    let (hits_3, misses_3) = bundle.cache_stats();

    assert!(!run_ja.glyphs.is_empty());
    assert!(!run_en.glyphs.is_empty());
    assert_eq!(run_ja.glyphs.len(), run_ja_hit.glyphs.len());
    assert_eq!(misses_1, misses_0 + 1);
    assert_eq!(
        misses_2,
        misses_1 + 1,
        "different langs must have distinct cache keys"
    );
    assert_eq!(
        misses_3, misses_2,
        "case-insensitive lang tags should hit cache"
    );
    assert!(hits_3 >= 1);

    // If a pan-CJK font with OpenType `locl` (Noto Serif CJK) is installed, verify regional
    // glyph substitution on U+9AA8 (骨) between ja and zh-Hans / zh-Hant.
    if let Ok(ttc_bytes) = fs::read("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc") {
        let mut cjk = FontBundle::new();
        let cjk_id = cjk.add_font(FontRole::CjkFallback, ttc_bytes, 0).unwrap();
        let g_ja = cjk.shape_run_full_lang(cjk_id, "骨", 12.0, false, &[], &[], Some("ja"));
        let g_sc = cjk.shape_run_full_lang(cjk_id, "骨", 12.0, false, &[], &[], Some("zh-Hans"));
        let g_tc = cjk.shape_run_full_lang(cjk_id, "骨", 12.0, false, &[], &[], Some("zh-Hant"));
        assert_eq!(g_ja.glyphs.len(), 1);
        assert_eq!(g_sc.glyphs.len(), 1);
        assert_eq!(g_tc.glyphs.len(), 1);
        assert!(
            g_ja.glyphs[0].glyph_id != g_sc.glyphs[0].glyph_id
                || g_ja.glyphs[0].glyph_id != g_tc.glyphs[0].glyph_id,
            "expected OpenType locl to select distinct regional glyph IDs for 骨: ja={}, sc={}, tc={}",
            g_ja.glyphs[0].glyph_id,
            g_sc.glyphs[0].glyph_id,
            g_tc.glyphs[0].glyph_id
        );
    }
}

#[test]
fn audit_missing_glyphs_detects_notdef_accurately() {
    let mut bundle = FontBundle::new();
    bundle
        .add_font(FontRole::Regular, dejavu_sans_bytes(), 0)
        .unwrap();

    // ASCII only -> zero missing glyphs.
    let doc_ok = prepare_document(
        "<!doctype html><html><body><p>Hello world</p></body></html>",
        &[],
    );
    let tree_ok = paginate_document(&doc_ok, &bundle).unwrap();
    assert!(tree_ok.audit_missing_glyphs(&bundle).is_empty());

    // CJK ideograph not covered by DejaVuSans -> reported as missing glyph on page 1.
    let doc_missing = prepare_document(
        "<!doctype html><html><body><p>Test 𠮷 missing</p></body></html>",
        &[],
    );
    let tree_missing = paginate_document(&doc_missing, &bundle).unwrap();
    let missing = tree_missing.audit_missing_glyphs(&bundle);
    assert_eq!(
        missing.len(),
        1,
        "expected 1 missing glyph, got {missing:?}"
    );
    assert_eq!(missing[0].page, 1);
    assert_eq!(missing[0].codepoint, "U+20BB7");
    assert_eq!(missing[0].character, "𠮷");
}

#[test]
fn webpub_combine_rewrites_subdir_relative_chapter_links() {
    let manifest = WebPubManifest {
        name: Some("Subdir Book".to_owned()),
        in_language: Some("ja".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "manuscripts/toc.md".to_owned(),
                name: Some("目次".to_owned()),
                rel: vec!["contents".to_owned()],
                page_break_before: None,
            },
            WebPubLink {
                url: "manuscripts/intro.md".to_owned(),
                name: Some("はじめに".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        ..Default::default()
    };
    let chapters = vec![
        (
            "manuscripts/toc.md".to_owned(),
            r#"<nav role="doc-toc"><a href="intro.md">はじめに</a></nav>"#.to_owned(),
        ),
        (
            "manuscripts/intro.md".to_owned(),
            r#"<h1>はじめに</h1>"#.to_owned(),
        ),
    ];
    let (combined, _) = combine_webpub_chapters(&manifest, &chapters, &[]);
    assert!(
        combined.contains(r##"href="#webpub-chapter-1""##),
        "expected relative link intro.md from manuscripts/toc.md to rewrite to #webpub-chapter-1:\n{combined}"
    );
    assert!(!combined.contains(r#"href="intro.md""#), "{combined}");
}

#[cfg(feature = "cli")]
#[test]
fn cli_audit_glyphs_and_markdown_figure_attributes() {
    use std::{
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sorane-typeset-bunsen-test-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();

    // 1x1 red PNG
    let png_1x1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(dir.join("pic.png"), png_1x1).unwrap();
    let md_path = dir.join("doc.md");
    fs::write(&md_path, "![Figure Caption](pic.png){width=75%}\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_sorane-typeset");
    let pdf_path = dir.join("out.pdf");
    let ir_path = dir.join("ir.json");
    let out = Command::new(bin)
        .args([
            "--font-regular",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "--audit-glyphs",
            "--fail-on-missing-glyphs",
            "--dump-ir",
            ir_path.to_str().unwrap(),
            "-o",
            pdf_path.to_str().unwrap(),
            md_path.to_str().unwrap(),
        ])
        .output()
        .expect("run sorane-typeset CLI");
    assert!(
        out.status.success(),
        "CLI should succeed with 0 missing glyphs: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ir = fs::read_to_string(&ir_path).unwrap();
    assert!(
        ir.contains("Figure Caption"),
        "standalone captioned image should promote alt text to figcaption"
    );
    assert!(
        !ir.contains("{width=75%}"),
        "image attribute block {{width=75%}} must be consumed, not rendered literally"
    );

    // Verify --fail-on-missing-glyphs exits non-zero when a glyph is missing.
    let bad_md = dir.join("bad.md");
    fs::write(&bad_md, "Missing glyph: 𠮷\n").unwrap();
    let bad_out = Command::new(bin)
        .args([
            "--font-regular",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "--fail-on-missing-glyphs",
            "-o",
            dir.join("bad.pdf").to_str().unwrap(),
            bad_md.to_str().unwrap(),
        ])
        .output()
        .expect("run sorane-typeset CLI");
    assert!(
        !bad_out.status.success(),
        "CLI must fail when --fail-on-missing-glyphs encounters .notdef"
    );
    let stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        stderr.contains("U+20BB7"),
        "stderr should report U+20BB7: {stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn named_page_with_break_before_restores_enclosing_page_name() {
    let mut bundle = FontBundle::new();
    bundle
        .add_font(FontRole::Regular, dejavu_sans_bytes(), 0)
        .unwrap();

    let css = r#"
        @page { size: A5; margin: 15mm; }
        @page front { margin: 20mm; }
        .front { page: front; break-before: page; }
        .body-ch { break-before: page; }
    "#;
    let html = r#"<!doctype html><html><body>
        <section><p>Cover</p></section>
        <section class="front"><p>Frontmatter</p></section>
        <section class="body-ch"><p>Chapter 1</p></section>
    </body></html>"#;
    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &bundle).unwrap();
    assert_eq!(
        tree.pages.len(),
        3,
        "expected 3 pages, got {}",
        tree.pages.len()
    );
    assert_eq!(tree.pages[0].page_name.as_deref(), None);
    assert_eq!(tree.pages[1].page_name.as_deref(), Some("front"));
    assert_eq!(
        tree.pages[2].page_name.as_deref(),
        None,
        "named page with break-before:page must not leak into subsequent chapters"
    );
}

#[test]
fn table_header_border_does_not_leak_as_inline_rounded_pill() {
    use sorane_typeset::layout::DrawItem;

    let mut bundle = FontBundle::new();
    bundle
        .add_font(FontRole::Regular, dejavu_sans_bytes(), 0)
        .unwrap();

    let css = r#"
        @page { size: A5; margin: 15mm; }
        table { width: 100%; border-collapse: collapse; }
        th { border-top: 1pt solid #1c355e; border-bottom: 1pt solid #1c355e; background: #edf1f7; }
    "#;
    let html = r#"<!doctype html><html><body>
        <table><thead><tr><th>Version</th><th>Notes</th></tr></thead>
        <tbody><tr><td>1.0</td><td>Initial</td></tr></tbody></table>
    </body></html>"#;
    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &bundle).unwrap();
    let rounded_pills = tree.pages[0]
        .items
        .iter()
        .filter(|it| matches!(it.item, DrawItem::RoundedRect { .. }))
        .count();
    assert_eq!(
        rounded_pills, 0,
        "table header cell borders must not emit inline RoundedRect pills around header text"
    );
}

#[test]
fn table_cells_with_explicit_borders_and_no_background_do_not_fill_black() {
    use std::sync::Arc;

    use hayro::{
        PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
        hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
    };
    use sorane_typeset::{
        layout::{DrawItem, SemanticTag},
        pdf::{PdfOptions, render_pdf},
    };

    let mut bundle = FontBundle::new();
    bundle
        .add_font(FontRole::Regular, dejavu_sans_bytes(), 0)
        .unwrap();

    let css = r#"
        @page { size: A5; margin: 15mm; }
        table { width: 100%; border-collapse: collapse; }
        th { border-top: 1pt solid #1c355e; border-bottom: 0.8pt solid #1c355e; background-color: #edf1f7; }
        td { border-bottom: 0.4pt solid #cccccc; padding: 3mm 2mm; }
    "#;
    let html = r#"<!doctype html><html><body>
        <table>
            <thead><tr><th>Year</th><th>Event</th><th>Notes</th></tr></thead>
            <tbody>
                <tr><td>1969</td><td>JIS C 6220</td><td></td></tr>
                <tr><td>1978</td><td>JIS C 6226</td><td>6,802 chars</td></tr>
                <tr><td>1991</td><td>Unicode 1.0</td><td>7,161 chars</td></tr>
                <tr><td>2023</td><td>MJ+</td><td>Approx. 70,000 chars</td></tr>
            </tbody>
        </table>
    </body></html>"#;

    let doc = prepare_document(html, &[css]);
    let tree = paginate_document(&doc, &bundle).unwrap();
    let noop_artifact_rects = tree.pages[0]
        .items
        .iter()
        .filter(|it| {
            matches!(it.tag, SemanticTag::Artifact)
                && matches!(
                    it.item,
                    DrawItem::Rect {
                        fill: None,
                        stroke: None,
                        ..
                    }
                )
        })
        .count();
    assert_eq!(
        noop_artifact_rects, 0,
        "content-bearing table cells with explicit borders and no fill should not emit unpainted artifact rects"
    );

    let pdf_bytes = render_pdf(&tree, &bundle, &PdfOptions::default()).unwrap();
    let pdf = Pdf::new(Arc::new(pdf_bytes)).expect("hayro should parse rendered PDF");
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let pixmap = render(
        &pages[0],
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: 1.0,
            y_scale: 1.0,
            bg_color: WHITE,
        },
    );
    let total_px = pixmap.data().len();
    let very_dark_px = pixmap
        .data()
        .iter()
        .filter(|px| px.r < 30 && px.g < 30 && px.b < 30)
        .count();
    let dark_ratio = very_dark_px as f32 / total_px.max(1) as f32;
    assert!(
        dark_ratio < 0.03,
        "table cells with explicit borders and no background must not fall back to black fills (dark_ratio={dark_ratio:.4}, very_dark_px={very_dark_px}/{total_px})"
    );
}
