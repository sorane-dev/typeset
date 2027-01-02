// SPDX-License-Identifier: MIT OR Apache-2.0

//! Phase 22 integration tests (Direct `sorane-mark` typesetting):
//! - Cross-chapter `.md` <-> `.html` link rewriting in `combine_webpub_chapters`
//! - Multi-chapter Markdown WebPub (`publication.json` with `.md` entries) via CLI
//! - Pure Rust Mermaid diagram rendering (`sorane-mark/diagrams` / `oxmaid`) via CLI
//! - Direct `sorane-mark.toml` (`[publication]`) book typesetting (TOC, footnotes, determinism)
//! - Path traversal and symlink escape rejection for `sorane-mark.toml` entries

use sorane_typeset::webpub::{WebPubLink, WebPubManifest, combine_webpub_chapters};

#[test]
fn webpub_combine_rewrites_md_and_html_cross_chapter_links() {
    let manifest = WebPubManifest {
        name: Some("Direct Book".to_owned()),
        in_language: Some("ja".to_owned()),
        reading_order: vec![
            WebPubLink {
                url: "ch1.md".to_owned(),
                name: Some("Chapter 1".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "ch2.md".to_owned(),
                name: Some("Chapter 2".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
            WebPubLink {
                url: "appendix.html".to_owned(),
                name: Some("Appendix".to_owned()),
                rel: Vec::new(),
                page_break_before: None,
            },
        ],
        ..Default::default()
    };

    let chapters = vec![
        (
            "ch1.md".to_owned(),
            r#"<p><a href="ch2.html">ch2-html</a> <a href="ch2.html#sec-a">ch2-html-frag</a> <a href="ch2.md">ch2-md</a> <a href="ch2.md#sec-b">ch2-md-frag</a> <a href="appendix.md#app-1">app-md</a></p>"#.to_owned(),
        ),
        (
            "ch2.md".to_owned(),
            r#"<h1 id="sec-a">Section A</h1><h2 id="sec-b">Section B</h2>"#.to_owned(),
        ),
        (
            "appendix.html".to_owned(),
            r#"<h1 id="app-1">Appendix</h1>"#.to_owned(),
        ),
    ];

    let (combined, _) = combine_webpub_chapters(&manifest, &chapters, &[]);
    assert!(
        combined.contains(r##"href="#webpub-chapter-1""##),
        "expected ch2.html/ch2.md rewritten to #webpub-chapter-1:\n{combined}"
    );
    assert!(combined.contains(r##"href="#sec-a""##), "{combined}");
    assert!(combined.contains(r##"href="#sec-b""##), "{combined}");
    assert!(combined.contains(r##"href="#app-1""##), "{combined}");
    assert!(!combined.contains(r#"href="ch2.html"#), "{combined}");
    assert!(!combined.contains(r#"href="ch2.md"#), "{combined}");
    assert!(!combined.contains(r#"href="appendix.md"#), "{combined}");
}

#[cfg(feature = "cli")]
mod cli_tests {
    use std::{
        fs,
        path::PathBuf,
        process::Command,
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };

    use hayro::{
        PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
        hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
    };

    // 1x1 red PNG
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sorane-typeset-phase22-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn count_red_pixels(pdf_bytes: &[u8], page_idx: usize) -> usize {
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
            .filter(|px| px.r > 200 && px.g < 60 && px.b < 60)
            .count()
    }

    fn count_dark_pixels(pdf_bytes: &[u8], page_idx: usize) -> usize {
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
            .filter(|px| px.r < 120 && px.g < 120 && px.b < 120)
            .count()
    }

    #[test]
    fn cli_book_revisions_resolve_each_editions_chapters_and_preserve_the_final_pdf() {
        for (manifest, contents) in [
            (
                "publication.json",
                r#"{"name":"Pilot","readingOrder":[{"url":"a.md"},{"url":"b.md"}]}"#,
            ),
            (
                "sorane-mark.toml",
                "[publication]\ntitle = \"Pilot\"\nentries = [\"a.md\", \"b.md\"]\n",
            ),
        ] {
            let dir = temp_dir("book-diff");
            let old = dir.join("old");
            let new = dir.join("new");
            for (edition, body) in [(&old, "Initial"), (&new, "Revised")] {
                fs::create_dir(edition).unwrap();
                fs::write(edition.join(manifest), contents).unwrap();
                fs::write(edition.join("a.md"), "# One\n\nUnchanged.\n").unwrap();
                fs::write(edition.join("b.md"), format!("# Two\n\n{body}.\n")).unwrap();
            }

            let report = dir.join("changes.json");
            let proof = dir.join("proof.pdf");
            let review = dir.join("review.html");
            let pdf = dir.join("out.pdf");
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"));
            cmd.arg("--auto-fonts").arg("-o").arg(&pdf);
            let single = cmd.arg(&new).output().unwrap();
            assert!(
                single.status.success(),
                "{}",
                String::from_utf8_lossy(&single.stderr)
            );
            let clean = fs::read(&pdf).unwrap();
            let changed = cmd
                .arg("--webpub")
                .arg("--diff-against")
                .arg(old.join(manifest))
                .arg("--diff-json")
                .arg(&report)
                .arg("--diff-pdf")
                .arg(&proof)
                .arg("--diff-html")
                .arg(&review)
                .output()
                .unwrap();
            assert!(
                changed.status.success(),
                "{}",
                String::from_utf8_lossy(&changed.stderr)
            );
            assert_eq!(clean, fs::read(&pdf).unwrap());
            let bytes = fs::read(&proof).unwrap();
            assert!(bytes.starts_with(b"%PDF-") && bytes != clean);
            let diff: serde_json::Value =
                serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
            assert_eq!(diff["identical"], false);
            let html = fs::read_to_string(&review).unwrap();
            assert!(!html.contains(dir.to_str().unwrap()));
            let block = html
                .split_once(r#"id="review-data">"#)
                .unwrap()
                .1
                .split_once("</script>")
                .unwrap()
                .0;
            let data: serde_json::Value = serde_json::from_str(block).unwrap();
            assert_eq!(data["report"], diff);
            assert_eq!(data["proof"], "proof.pdf");
            assert_eq!(data["revised"], "out.pdf");
            assert_eq!(data["revisions"].as_array().unwrap().len(), 1);
            for (field, expected) in [("old_text", "Initial"), ("new_text", "Revised")] {
                assert!(
                    diff["changes"].as_array().unwrap().iter().any(|c| c[field]
                        .as_str()
                        .is_some_and(|text| text.contains(expected))),
                    "{diff}"
                );
            }
            fs::copy(new.join("b.md"), old.join("b.md")).unwrap();
            let same = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
                .args(["check", "--auto-fonts", "--diff-against"])
                .arg(&old)
                .arg("--diff-json")
                .arg(&report)
                .arg(new.join(manifest))
                .output()
                .unwrap();
            assert!(
                same.status.success(),
                "{}",
                String::from_utf8_lossy(&same.stderr)
            );
            let diff: serde_json::Value =
                serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
            assert_eq!(diff["identical"], true);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn cli_book_diff_checks_the_baseline_before_writing_outputs() {
        let dir = temp_dir("invalid-baseline");
        let old = dir.join("old");
        fs::create_dir(&old).unwrap();
        let manifest = old.join("publication.json");
        let source = r#"{"readingOrder":[{"url":"../new.md"}]}"#;
        fs::write(&manifest, source).unwrap();
        let revised = dir.join("new.md");
        fs::write(&revised, "# Title\n").unwrap();
        for (report, reason) in [
            (dir.join("out.json"), "traversal"),
            (manifest.clone(), "own output file"),
            (revised.clone(), "own output file"),
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
                .args(["check", "--auto-fonts", "--diff-against"])
                .arg(&old)
                .arg("--diff-json")
                .arg(report)
                .arg(&revised)
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && err.contains(reason), "{err}");
        }
        assert!(!dir.join("out.json").exists());
        assert_eq!(fs::read_to_string(manifest).unwrap(), source);
        assert_eq!(fs::read_to_string(revised).unwrap(), "# Title\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cli_webpub_markdown_chapters_end_to_end() {
        let dir = temp_dir("webpub-md");
        fs::create_dir_all(dir.join("figures")).unwrap();
        fs::write(dir.join("figures/dot.png"), PNG_1X1).unwrap();
        fs::write(
            dir.join("style.css"),
            "@page { size: A5; margin: 16mm; }\nimg { width: 24mm; height: 24mm; }\n",
        )
        .unwrap();
        fs::write(
            dir.join("ch1.md"),
            "# First Chapter\n\nSee [Second Chapter](ch2.md#section-a).\n\n![dot](figures/dot.png)\n",
        )
        .unwrap();
        fs::write(
            dir.join("ch2.md"),
            "# Second Chapter\n\n## Section A {#section-a}\n\nLinked target body text.\n",
        )
        .unwrap();
        fs::write(
            dir.join("publication.json"),
            serde_json::json!({
                "name": "Markdown WebPub Book",
                "inLanguage": "ja",
                "resources": [{ "url": "style.css" }],
                "readingOrder": [
                    { "url": "ch1.md", "name": "First Chapter" },
                    { "url": "ch2.md", "name": "Second Chapter", "pageBreakBefore": "recto" }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let pdf_path = dir.join("book.pdf");
        let report_path = dir.join("report.json");
        let output = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--strict-layout",
                "--layout-report",
                report_path.to_str().unwrap(),
                "-o",
                pdf_path.to_str().unwrap(),
                dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let pdf_bytes = fs::read(&pdf_path).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(&report_path).unwrap()).unwrap();
        assert!(report["pages"].as_array().unwrap().len() >= 3, "{report}");
        assert!(
            !report["outlines"].as_array().unwrap().is_empty(),
            "{report}"
        );
        for page in report["pages"].as_array().unwrap() {
            assert!(
                page["unresolved_fragments"].as_array().unwrap().is_empty(),
                "{report}"
            );
        }
        assert!(
            count_red_pixels(&pdf_bytes, 0) > 100,
            "expected local PNG image rendered on page 1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_markdown_mermaid_renders_pure_rust_svg() {
        let dir = temp_dir("mermaid");
        let md_path = dir.join("diagrams.md");
        fs::write(
            &md_path,
            concat!(
                "# Mermaid Direct Test\n\n",
                "```mermaid\n",
                "sequenceDiagram\n",
                "    participant B as ブラウザ\n",
                "    participant V as monban（Verifier）\n",
                "    B->>V: GET /vp/start\n",
                "    V-->>B: QR コードページ\n",
                "```\n\n",
                "```mermaid\n",
                "flowchart LR\n",
                "    A[開始] --> B[検証]\n",
                "    B --> C[完了]\n",
                "```\n",
            ),
        )
        .unwrap();

        let pdf_path = dir.join("diagrams.pdf");
        let ir_path = dir.join("ir.json");
        let output = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--highlight",
                "--dump-ir",
                ir_path.to_str().unwrap(),
                "-o",
                pdf_path.to_str().unwrap(),
                md_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let ir_text = fs::read_to_string(&ir_path).unwrap();
        assert!(
            !ir_text.contains("sequenceDiagram"),
            "expected Mermaid block rendered as SVG instead of raw code text"
        );
        assert!(
            !ir_text.contains("flowchart LR"),
            "expected Mermaid flowchart rendered as SVG instead of raw code text"
        );
        assert!(
            ir_text.contains("\"Svg\"") || ir_text.contains("\"Image\""),
            "expected diagram draw item in FragmentTree IR"
        );
        let pdf_bytes = fs::read(&pdf_path).unwrap();
        assert!(count_dark_pixels(&pdf_bytes, 0) > 200);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_sorane_mark_toml_publication_direct_typeset() {
        let dir = temp_dir("toml-pub");
        fs::write(
            dir.join("sorane-mark.toml"),
            concat!(
                "[publication]\n",
                "title = \"直接組版ブック\"\n",
                "lang = \"ja\"\n",
                "size = \"A5\"\n",
                "toc = true\n",
                "inline_footnotes = true\n",
                "sectionize = true\n",
                "entries = [\"01-intro.md\", \"02-detail.md\"]\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("01-intro.md"),
            concat!(
                "# はじめに\n\n",
                "これは本文です[^fn1]。[詳細](02-detail.md#details)を参照してください。\n\n",
                "[^fn1]: 脚注のテストです。\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("02-detail.md"),
            concat!(
                "# 詳細 {#details}\n\n",
                "```rust\n",
                "fn greet(name: &str) -> String {\n",
                "    format!(\"Hello, {name}!\")\n",
                "}\n",
                "```\n\n",
                "```mermaid\n",
                "flowchart LR\n",
                "    Input[Markdown] --> Engine[sorane-typeset]\n",
                "    Engine --> Out[PDF]\n",
                "```\n",
            ),
        )
        .unwrap();

        let pdf_a = dir.join("from-file.pdf");
        let pdf_b = dir.join("from-dir.pdf");
        let report_path = dir.join("report.json");
        let toml_path = dir.join("sorane-mark.toml");

        let out_a = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--highlight",
                "--layout-report",
                report_path.to_str().unwrap(),
                "-o",
                pdf_a.to_str().unwrap(),
                toml_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out_a.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out_a.stderr)
        );

        let out_b = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--highlight",
                "-o",
                pdf_b.to_str().unwrap(),
                dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out_b.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out_b.stderr)
        );

        let bytes_a = fs::read(&pdf_a).unwrap();
        let bytes_b = fs::read(&pdf_b).unwrap();
        assert_eq!(bytes_a, bytes_b, "expected byte-identical PDF outputs");

        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(&report_path).unwrap()).unwrap();
        assert!(report["pages"].as_array().unwrap().len() >= 3, "{report}");
        assert!(
            !report["outlines"].as_array().unwrap().is_empty(),
            "{report}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_sorane_mark_toml_rejects_traversal_and_symlink_escape() {
        let base = temp_dir("toml-sec");
        let proj = base.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let outside = base.join("secret.md");
        fs::write(&outside, "# Secret\n").unwrap();

        // Path traversal via ../
        fs::write(
            proj.join("sorane-mark.toml"),
            "[publication]\nentries = [\"../secret.md\"]\n",
        )
        .unwrap();
        let out_trav = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args(["check", "--auto-fonts", proj.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(!out_trav.status.success(), "traversal must be rejected");

        // Symlink escape
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, proj.join("escape.md")).unwrap();
            fs::write(
                proj.join("sorane-mark.toml"),
                "[publication]\nentries = [\"escape.md\"]\n",
            )
            .unwrap();
            let out_sym = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
                .args(["check", "--auto-fonts", proj.to_str().unwrap()])
                .output()
                .unwrap();
            assert!(!out_sym.status.success(), "symlink escape must be rejected");
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_allow_safe_html_heading_classes_and_figure_attrs() {
        let dir = temp_dir("allow-safe-html");
        fs::create_dir_all(dir.join("figures")).unwrap();
        fs::write(dir.join("figures/dot.png"), PNG_1X1).unwrap();
        fs::write(
            dir.join("chapter.md"),
            concat!(
                "<div class=\"cover\" style=\"display: flex; flex-direction: column; justify-content: center;\">\n\n",
                "# Book Cover {.no-number}\n\n",
                "</div>\n\n",
                "## Body Section\n\n",
                "Safe inline <span id=\"idx-foo\" class=\"idx\">**term**</span> text.\n\n",
                "<script>alert(1)</script>\n\n",
                "<div onclick=\"bad()\">clean text</div>\n\n",
                "![Caption](figures/dot.png){.figure}\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("style.css"),
            concat!(
                "@page { size: A5; margin: 16mm; }\n",
                ".cover { min-height: 80mm; }\n",
                "figure.figure img { width: 24mm; height: 24mm; }\n",
            ),
        )
        .unwrap();

        // 1. CLI flag --allow-safe-html on single Markdown file
        let pdf_cli = dir.join("cli.pdf");
        let ir_cli = dir.join("cli-ir.json");
        let out_cli = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--allow-safe-html",
                "--extra-css",
                dir.join("style.css").to_str().unwrap(),
                "--dump-ir",
                ir_cli.to_str().unwrap(),
                "-o",
                pdf_cli.to_str().unwrap(),
                dir.join("chapter.md").to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out_cli.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out_cli.stderr)
        );
        let pdf_cli_bytes = fs::read(&pdf_cli).unwrap();
        let ir_cli_str = fs::read_to_string(&ir_cli).unwrap();
        assert!(
            ir_cli_str.contains("idx-foo"),
            "expected idx-foo anchor in IR when --allow-safe-html is set"
        );
        assert!(
            ir_cli_str.contains("\"<script>alert(1)</script>") || !ir_cli_str.contains("alert(1)"),
            "unsafe <script> must be escaped as literal text or stripped"
        );
        assert!(
            !ir_cli_str.contains("onclick"),
            "unsafe onclick attribute must be stripped"
        );
        assert!(
            !ir_cli_str.contains(".no-number"),
            "heading brace class syntax must not leak into rendered text"
        );
        assert!(
            count_red_pixels(&pdf_cli_bytes, 0) > 100,
            "expected {{.figure}} PNG rendered into PDF"
        );

        // 2. sorane-mark.toml [publication] allow_safe_html = true
        fs::write(
            dir.join("sorane-mark.toml"),
            concat!(
                "[publication]\n",
                "entries = [\"chapter.md\"]\n",
                "theme = \"style.css\"\n",
                "toc = false\n",
                "allow_safe_html = true\n",
            ),
        )
        .unwrap();
        let pdf_cfg = dir.join("cfg.pdf");
        let ir_cfg = dir.join("cfg-ir.json");
        let out_cfg = Command::new(env!("CARGO_BIN_EXE_sorane-typeset"))
            .args([
                "--auto-fonts",
                "--dump-ir",
                ir_cfg.to_str().unwrap(),
                "-o",
                pdf_cfg.to_str().unwrap(),
                dir.join("sorane-mark.toml").to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out_cfg.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out_cfg.stderr)
        );
        let pdf_cfg_bytes = fs::read(&pdf_cfg).unwrap();
        let ir_cfg_str = fs::read_to_string(&ir_cfg).unwrap();
        assert!(
            ir_cfg_str.contains("idx-foo"),
            "expected idx-foo anchor in IR when publication allow_safe_html = true"
        );
        assert!(
            ir_cfg_str.contains("\"<script>alert(1)</script>") || !ir_cfg_str.contains("alert(1)"),
            "unsafe <script> must be escaped as literal text or stripped"
        );
        assert!(
            !ir_cfg_str.contains("onclick"),
            "unsafe onclick attribute must be stripped"
        );
        assert!(
            !ir_cfg_str.contains(".no-number"),
            "heading brace class syntax must not leak into rendered text"
        );
        assert!(
            count_red_pixels(&pdf_cfg_bytes, 0) > 100,
            "expected {{.figure}} PNG rendered into project PDF"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
