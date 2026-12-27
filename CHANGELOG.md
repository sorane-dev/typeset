# Changelog

All notable changes to `sorane-typeset` and `@sorane/typeset` are documented here. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **v0.5.0 — Paragraph Optimization, OpenType Features & Shaping Cache**:
  - Added deterministic `ShapingSession` and `FontBundle` shaping/charmap caches (scaled to 32,768 shaped runs).
  - Added CSS Fonts 3/4 OpenType features (`font-feature-settings`, `font-variant-ligatures`, `font-variant-numeric`, `font-variant-east-asian`), `@font-face` `unicode-range` composite families, CSS Text 4 `text-spacing-trim` & `text-autospace`, residual advance normalization to prevent double-kerning with `palt`/`vpal`, and deterministic fixed-point Knuth-Plass (`text-wrap: pretty | balance`) for horizontal & vertical layouts.
- **v0.6.0 — JLREQ Deepening & Automatic Hyphenation**:
  - Added feature-gated Pure Rust Liang automatic hyphenation (`hyphens: auto | manual | none`, `hyphenation` feature).
  - Added group/jukugo ruby line-splitting, dual-sided `<rtc>` ruby, `vertical-lr` progression, outer-margin sidenotes (`float: sidenote`) with collision avoidance, horizontal optical margins (`hanging-punctuation`), and CSS-faithful headings.
- **v0.7.0 — CSS Layout Expressiveness, 2D MathML & Vertical Comparison Tables**:
  - Added `border-style` (`solid`/`dashed`/`dotted`/`double`), 1–4 value per-corner `border-radius`, `background-image` (`linear-gradient()` & `url(data:...)`), `float: left | right` wraparound with `clear`, `position: relative | absolute`, and `column-fill: balance`.
  - Added OpenType `MATH` `MathKern` 4-corner staircase script kerning, `<mlabeledtr>` flush equation numbering, and automatic multi-line display math breaking.
  - Enabled embedded SVG/raster images, MathML, nested tables, and footnotes inside vertical comparison tables without horizontal fallback.
- **v0.8.0 — Variable Fonts, Commercial Print Standards, Index, Footnote Streams & BiDi**:
  - Added OpenType `fvar` Variable Fonts (`font-variation-settings`, `font-optical-sizing: auto | none`, continuous `wght` mapping, `krilla::text::Font::new_variable`).
  - Added `PdfStandard::PdfA4` (ISO 19005-4 / PDF 2.0) and `PdfStandard::PdfX4` (CMYK ICC `/DestOutputProfile` + `/S /GTS_PDFX` `/OutputIntents` + `/GTS_PDFXVersion (PDF/X-4)` + `PdfOptions::output_intent_name`), plus strict PDF/UA-1 `/L`→`/LI`→`/Lbl`+`/LBody`, MathML `/Formula`, and per-element `/Lang` tagging.
  - Added back-of-book index generation (`data-index`, `data-index-sub`, `data-index-sort`, `role="doc-index"`, `compress_page_ranges`, clickable links, multi-pass convergence), multiple named footnote streams (`float: footnote(<name>)`, `data-footnote-stream`), and Pure Rust UAX #9 BiDi (`direction: rtl`, `dir="rtl"`, `unicode-bidi`, bracket mirroring, RTL shaping, L2 visual reordering).
- **v0.9.0–v1.0.0 — Scalability, Visual QA, Hardening & API Stability**:
  - Added indexed CSS selector bucketing (`SelectorIndex` by pseudo-element/ID/class/tag), `OnceLock`-cached UA print stylesheet, and $O(1)$ speculative undo snapshots for 300–1,000+ page books.
  - Hardened parser/layout boundaries with iterative DOM/cascade traversals, strict recursion depth & page-count caps, clamped table spans (`colspan`/`rowspan`), and load-time OpenType `head`/`maxp`/`rustybuzz` font validation.
  - Added `IR_SCHEMA_VERSION` / `ENGINE_VERSION` constants, `@sorane/typeset` WASM options for `pdf-a4`/`pdf-x4`/`cmykProfile`/`outputIntentName`, `hayro` automated raster regression audits, and adversarial fuzzing tests (`phase20_v10_scale_visual_fuzz_and_api.rs`).
- **Book Readiness (Phase 21) & Direct `sorane-mark 1.0.0-rc.2` Typesetting (Phase 22)**:
  - Upgraded `sorane-mark` dependency to `1.0.0-rc.2` (with `diagrams` enabled under `cli`) and wired `--allow-safe-html` (plus `sorane-mark.toml` `[publication]` `allow_safe_html`) through the `sorane-typeset` CLI for safe book HTML (`<div class="cover">`, `<span id="idx-...">`), heading brace classes (`{.no-number}`), and standalone image `<figure>` wrapping (`{.figure}` / `{.mermaid-figure}`).
  - Added `.md`↔`.html` cross-chapter link aliasing, `render_webpub_{manifest_file,directory}_with_transform`, `resolve_contained_file_under`, local image inlining (PNG/JPEG/WebP/SVG with strict directory containment), recursive CSS `@import` flattening, `pageBreakBefore`, and `data-chapter-title` in `webpub.rs`.
  - Added `eval_calc_pt` / `eval_math_length_pt` (`calc()`/`min()`/`max()`), `object-fit: contain | scale-down`, `columns` shorthand + balanced multi-column `<ul>`/`<ol>`, root `var(--...)` resolution in `@page`, explicit-height/`min-height` cover Flexbox & nested Flex/Grid (preserving row-band pagination), SVG `<foreignObject>` fallback (`svg_compat.rs`), hierarchical PDF outlines, `::before`/`::after` `float: footnote` handling with counter deduplication, `nowrap` table column min-width preservation, and trailing blank page suppression (`phase21_book_readiness.rs`, `phase22_soranemark_direct.rs`).

## [0.4.0] - 2026-12-27

- `font`: Added pure-Rust WOFF and WOFF2 font container decoding (`wuff` `0.2`) in `FontBundle::add_font`, `FontBundle::add_named_font`, inline `@font-face` `data:` URIs, CLI, and `@sorane/typeset` WebAssembly bindings.
- `layout`: Added row-band pagination across pages and columns for tall `taffy` Flex/Grid containers in `layout_taffy_container` (preserving `break-inside: avoid` keep-together behavior).
- `ja` / `vertical`: Expanded Unicode UAX #50 upright ranges (enclosed/CJK-compat/symbol blocks), added `hanging-punctuation: first` (opening bracket hang) and `hanging-punctuation: last` closing bracket support, supported inline formatting elements (`<strong>`, `<u>`, `<a>`, `<span>`, etc.) inside `.sorane-warichu`, and fixed multi-column `vertical-rl` footnote wrapping width (`page_content_w`).
- `css`: Added `text-underline-offset`, `text-decoration-thickness`, and `margin-trim` (`block` / `block-start` / `block-end`).
- `pdf`: Deduplicated identical `krilla::Font` faces in `pdf.rs` to avoid duplicate embedded font streams.
- `wasm`: Added explicit font/HTML input validation diagnostics in `crates/sorane-typeset/wasm/loader.mjs` and documented browser WOFF2 and Cloudflare Workers `wasmBytes` usage in `crates/sorane-typeset/wasm/README.md`.
- `refactor` / `chore`: Modularized `inline.rs` into `inline/{mod,color,ruby}.rs` and updated Cargo, npm, and CI dependencies.

## [0.3.2] - 2026-12-27

- Extracted `sorane-typeset`, `@sorane/typeset`, legislative typesetting fixtures, and CSS Paged Media conformance specs from [`sorane-dev/mark`](https://github.com/sorane-dev/mark) into a dedicated repository (`sorane-dev/typeset`) with preserved git history, standalone `Cargo.lock`, and independent CI/release/crates.io workflows.
- Updated `dev-dependencies` from `sorane-gov-xml` `0.12` to `sorane-xml` `0.14` and decoupled `sorane-mark` to a crates.io dependency (`0.14`).
- Included `assets/jp-diet-bill.css` and `assets/legislation.css` required by `scripts/compare-legislation-body.py` and legislative typesetting examples.
- Updated standalone repository documentation links (`docs/css-typesetting-spec.md`, `crates/sorane-typeset/README.md`).

## [0.3.1] - 2026-12-25

- `font` / `pdf` / `layout`: Added `hardened_usvg_options` blocking local filesystem reads via `<image href="...">` and nested SVG/SVGZ data URIs while allowing bounded inline raster images up to 8 MiB.
- `webpub`: Added `canonicalize`-based directory containment and regular-file validation in `resolve_contained_file` to prevent symlink escapes.
- `math`: Bounded MathML recursion depth (`MAX_MATHML_DEPTH = 128`) and converted `find_math_node` to iterative traversal.
- Prior release history (v0.1.0–v0.3.1) is preserved in [`sorane-dev/mark/CHANGELOG.md`](https://github.com/sorane-dev/mark/blob/main/CHANGELOG.md) and in this repository's git log.
