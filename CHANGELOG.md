# Changelog

All notable changes to `sorane-typeset` and `@sorane/typeset` are documented here. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Compare WebPub and Sorane Mark project editions with `--diff-against`. The offline `--diff-html` view groups text revisions across page boundaries, retains the full page comparison and exports review decisions. Rust callers can use `diff::diff_text_across_pages`.

## [1.7.1] - 2027-01-01

### Fixed
- EPUB export preserves label text while removing references to discarded form controls, including missing IDs in `output` lists. (#57)
- Print preflight now checks ink coverage and small black text using the colors emitted to PDF. It applies the selected PDF/X profile limits. The Wasm JSON and HTML reports now fail if the PDF cannot be generated. (#46, #55)
- Tagged PDF headings follow the preceding heading level, including generated Japanese index groups. Vertical links and highlights follow the text advance direction. (#47, #53, #55)
- The full and compact Wasm loaders now expose the documented `preflightHtmlToHtmlReport`, `diffHtmlToJson`, and `analyzeBookStructureToJson` functions. (#48, #55)
- Revision proofs detect paint, decoration, and page geometry changes. Upright vertical text no longer triggers spurious horizontal overflow warnings. (#49, #55)
- Corrected CSS `font` shorthand parsing and HTML title and language defaults for PDF output. (#50, #55)
- Blocks with `break-inside: avoid` that exceed a full page can start in the remaining space. This can change pagination, so regenerate page references and review proofs when upgrading. (#54, #55)

### Security
- Tightened input limits and validation for SVG, raster images, fonts, CSS, MathML, and PDF generation. EPUB and WebPub processing now filters active content and checks archive paths. (#51)

### Build and distribution
- Added a deterministic serial number to the CycloneDX SBOM for release attestations. (#43)
- Updated `wasm-bindgen` to 0.2.132 and the `sorane-mark` and test-only `sorane-xml` dependencies to the 1.4 series. Corrected dependency documentation. (#44, #45, #52, #55)

## [1.7.0] - 2026-12-31

### Added
- **Composite `@font-face` Metrics & Mojigumi Presets (PR #39)**:
  - Added `@font-face` metric override descriptors (`size-adjust`, `ascent-override`, `descent-override`, `line-gap-override`, `-sorane-baseline-shift`) for both `data:` and `local(...)` rules across horizontal and vertical layout (`FontFaceMetricsOverride`).
  - Added Japanese mojigumi spacing presets (`MojigumiPreset` / `-sorane-mojigumi-preset: standard | yakumono-hankaku | gyomatsu-hankaku | gyomatsu-zenkaku`).
- **Pure Rust ICC RGB→CMYK CMM, Single-Plate Proofs, TAC Heatmap & HTML Preflight Certificate (PR #39)**:
  - Added pure safe Rust ICC color management module (`src/pdf/cmm.rs`: `IccCmykTransform`, `RenderingIntent`, `SeparationPlate`) parsing ICC v2 (`mft1`/`mft2`) and v4 (`mBA `) CMYK `prtr` `B2A0`/`B2A1`/`B2A2` LUTs with Bradford D65→D50 adaptation, XYZ/Lab PCS, Adobe Black Point Compensation, all 4 rendering intents, TAC-clamped analytic GCR fallback, and $17^3$ fast raster separation for vectors, gradients, and FlateDecode rasters (`--convert-rgb-to-cmyk`, `--rendering-intent`, `--no-bpc`).
  - Added single-plate monochrome separation proofs (`--separation-plate cyan|magenta|yellow|black`), Total Area Coverage (`>300%`/`>320%`) & overprint visual heatmap proof overlay (`--tac-heatmap`), and standalone HTML press-readiness certificate (`preflight_report_to_html` / `--preflight-report-html` / WASM `preflightHtmlToHtmlReport`).
- **Spread-Spanning Figures, Book Structure Planner (台割) & Running Header Auto-Fit (PR #39)**:
  - Added spine-spanning double-page figures (`-sorane-spread-span: both`, `.sorane-spread-figure`, `.spread`, `data-spread-span="both"`) in both horizontal LTR and `vertical-rl` RTL with opposite-side spine clipping and optional `<figcaption>`.
  - Added commercial book structure & signature planner (`FragmentTree::analyze_book_structure`, `BookStructureReport`, CLI `--book-plan` / `--book-plan-json`, WASM `analyzeBookStructureToJson`) reporting signature count/padding, chapter recto/verso parity, blank pages, and trailing short-page warnings.
  - Added `@page` running header auto-shrink and ellipsis truncation (`RunningFit`, `-sorane-running-fit: shrink | ellipsis`, `text-overflow: ellipsis`) for horizontal and vertical margin boxes.
- **Japanese Gojuon Index Auto-Grouping & Reading Normalization (PR #39)**:
  - Added JIS X 4061 Gojuon collation key normalization (`normalize_ja_gojuon_key`, `ja_gojuon_group_heading`) with automatic `あ`–`わ` / `英数・記号` `Heading(3)` group headings in `role="doc-index"` for Japanese/kana indexes (`data-index-group="none"` to opt out).
- **Visual Revision Diff & Redline Proof PDF (PR #39)**:
  - Added `src/diff.rs` (`diff_fragment_trees`, `build_revision_proof_tree`, `DocumentDiffReport`) producing edition diffs with translucent highlights, recto/verso-aware outer-margin change bars, structured JSON output, CLI flags (`--diff-against`, `--diff-pdf`, `--diff-json`), and WASM `diffHtmlToJson`.
- **OpenType `COLR` v0/v1 Color Fonts & `PdfStandard::PdfX6` (ISO 15930-9:2020) (PR #39)**:
  - Added pure-Rust `COLR` v0/v1 color glyph extraction (`FontBundle::has_colr_table`, `extract_colr_glyph_commands`) and multi-color vector PDF rendering.
  - Added `PdfStandard::PdfX6` (`--pdf-standard pdf-x6`, WASM `"pdf-x6"`) emitting `%PDF-2.0`, CMYK `prtr` ICC profiles up to v4.4, `GTS_PDFX` `/OutputIntents`, `PDF/X-6` XMP & `/Info`, and `audit_pdfx6_bytes`.

### Security & Hardening
- **SORANE-SEC-GL Wave 0–4.4 Hardening (PR #38)**:
  - Enforced `#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]` across the crate library and eliminated all production `unwrap`/`expect` calls.
  - Hardened untrusted HTML/CSS/SVG/DOM/EPUB/WebPub/CLI/PDF input bounds, added `deny.toml` + `cargo deny check` supply-chain gate, added signed WASM manifest emission & loader verification (`emit-manifest.mjs`, `test-wasm-loader-security.mjs`), added Dependabot & adversarial fuzz regression coverage (`tests/adversarial_fuzz.rs`), and pinned release/audit tool checksums.

### Changed
- Upgraded `skrifa` from `0.42.1` to `0.50.0` (PR #40).

### Documentation
- Updated `docs/css-typesetting-spec.md`, `docs/prepress-pdfx4-spec.md`, `crates/sorane-typeset/README.md`, and `crates/sorane-typeset/wasm/loader.d.mts` for v1.7.0.

## [1.6.0] - 2026-12-31

### Added
- **Comprehensive W3C JLREQ Line Composition, Ruby/Warichu/Hashira Parity & Kihon-Hanmen Grid (PR #35)**:
  - Added combining voiced/semi-voiced kana cluster protection (`U+3099`/`U+309A`) in `iter_ivs_clusters`, expanded `JlreqDetailedClass`, prefix/postfix inseparability (`¥100`, `20℃`), comma/period + middle-dot `-0.5em` yakumono compression, JLREQ §3.1.7 post-divided-punctuation spacing (`！？‼⁇⁈⁉`), §3.8.2–§3.8.3 push-in-first 3-stage line adjustment, §3.8.4 priority justification tiers, and §3.1.5 paragraph-start opening bracket alignment (`-sorane-paragraph-start-bracket: auto | flush | half-width | full-width`) in both horizontal and vertical modes.
  - Added horizontal `text-emphasis` marks (§3.5), horizontal ruby overhang onto adjacent kana/kanji (§3.3.3) with line-start/line-end flush alignment (§3.3.4), horizontal warichu (`.sorane-warichu`/`.warichu`, §3.4), and vertical `@page` margin boxes (`writing-mode`/`text-orientation`/`text-combine-upright` for `@left-*`/`@right-*` hashira and tate-chu-yoko page numbers, §2.6).
  - Added heading line allocation (`-sorane-gyodori: 1..=16`, §4.1.6), character-span justification (`-sorane-jidori: 2..=64`, §4.1.7), figure/island line-grid integer snapping (§4.3.3), and vertical `column-count` multi-column flow (including `body` and scoped `<section>` containers with horizontal `column-rule`, §2.3).
- **OpenType Vertical Polishing, Multi-Signature Booklets, Modern Font Formats & Beyond 64K (PR #35)**:
  - Added `break-before`/`break-after: recto | verso` (with RTL vertical odd-page `:left` parity) and fixed `@page :blank` master application on inserted blank pages.
  - Added multi-signature booklet imposition (`ImpositionOptions::with_signature_pages` / CLI `--signature-pages`) and registration-color stepped spine collation marks (`with_collation_marks` / CLI `--collation-marks`), exposed in `@sorane/typeset` TypeScript definitions.
  - Added `text-spacing-trim: trim-all` (`halt`/`vhal`/`vkrn` OpenType feature activation), vertical `font-variation-settings` propagation, UAX #50 `Tr` 90° clockwise fallback for fonts missing `vert` GSUB, OpenType `SVG ` color glyph rendering (`krilla_svg::render_svg_glyph`), `FontFormatCapabilities` inspection (`CFF2`/`COLR` v0–v1/`SVG `/`sbix`/`CBDT`/`fvar`/`avar` v2/Beyond 64K `num_glyphs > 65_535`), and a safe vector-outline PDF bridge for glyph IDs `> 65,535`.
- **Remaining JLREQ Gaps Closed — Bousen, Emphasis, Vertical Multi-Col, Warichu, Ruby, Aijirushi, Widow-Chars, BASE & Kanbun (PR #36)**:
  - **Bousen & Emphasis (§3.3.9–§3.3.10)**: `text-decoration-style` (`solid`/`double`/`dotted`/`dashed`/`wavy` smooth cubic Bézier), `text-decoration-color`, `text-underline-position` (`auto`/`under`/`left`/`right` including vertical left/right 傍線), `text-emphasis-position` (`over`/`under`, `right`/`left`), `text-emphasis-color`, JLREQ §3.3.9 punctuation/bracket emphasis exemption (`is_jlreq_emphasis_exempt`), and ruby + emphasis opposite-side collision avoidance.
  - **Vertical Multi-Column & Gyodori Trim (§2.3 / §4.1.4 / §4.1.6)**: vertical `column-span: all` (with clipped horizontal `column-rule`), vertical `column-fill: balance`, and page/column-start gyodori leading-space suppression (`-sorane-gyodori-trim: auto | start | none`, `margin-trim: block | block-start`).
  - **Warichu, Ruby Controls & Vertical Aijirushi (§3.3.3 / §3.3.5 / §3.4.2–§3.4.3 / §4.2.5)**: horizontal & vertical warichu line-end splitting and automatic full-size surrounding brackets (`-sorane-warichu-brackets: auto`), `ruby-overhang: auto | none`, `ruby-merge: separate | collapse | auto`, and upright right-shoulder TCY footnote call labels (合印) in vertical mode.
  - **Extended Appendix A, Widow-Char Prevention, BASE Central Baseline & Kanbun Kundoku**: `JlreqDetailedClass` extensions (`cl-09` `IterationMark`, `cl-10` `ProlongedSound`, `cl-24` `GroupedNumber`, `cl-25` `UnitSymbol`, `cl-26` `WesternSpace`) with `line-break: strict | normal | loose` differentiation, paragraph final-line orphan-char prevention (`-sorane-widow-chars: 2..=6` in horizontal & vertical greedy + Knuth-Plass), OpenType `BASE`/`OS/2` vertical sideways Latin central baseline precision (`FontBundle::face_central_baseline_offset_em`, §3.2.1), and vertical Kanbun Kundoku (`KanbunMarkKind`: `.sorane-kaeriten`/`.sorane-okurigana`/`.sorane-tateten` + Unicode `U+3190..=U+319F` auto-positioning with fallback glyphs).

### Changed
- **Text Shaping Engine Migrated from `rustybuzz` to `harfrust 0.16` (PR #35)**:
  - Replaced `rustybuzz` with pure-Rust `harfrust` (HarfBuzz 15.2 port, `#![forbid(unsafe_code)]`) with native 32-bit `GlyphId` support and zero-copy `Blob::Shared`, improving OpenType layout fidelity and Beyond 64K readiness while maintaining byte-identical determinism.
- **Security CI Triad & Signed Release Hardening (PR #34)**:
  - Added the Security CI Triad (`CODE-CI-02`) and removed caches from signed release builds.
- **EPUB 3.3 Vertical Stylesheet Polish**:
  - Added reflowable CSS styling for `.sorane-tcy`, `.sorane-emphasis`, `.sorane-warichu`/`.warichu`, and Kanbun Kundoku classes in `EPUB_VERTICAL_RL_BASE_CSS`.

### Documentation
- Updated `docs/css-typesetting-spec.md`, `docs/prepress-pdfx4-spec.md`, `crates/sorane-typeset/README.md`, and `crates/sorane-typeset/wasm/loader.d.mts` for v1.6.0.

## [1.5.0] - 2026-12-31

### Added
- **Mermaid v13 Direct Markdown Typesetting (`sorane-mark` 1.3, PR #33)**:
  - Upgraded the `cli` Markdown pipeline dependency from `sorane-mark` `1.2` to `1.3`, bringing full Mermaid v13 support (all 34 diagram types including `json` / `yaml` data diagrams, `c4-beta`, embedded diagrams, `swimlane`, `layout: grid`, and `$$...$$` math labels) with statically resolved SVG colors directly into PDF and EPUB CLI rendering.
- **Compact `VariantGroups` Packing in Glyph Catalog Engine (PR #32)**:
  - Added compact 1-, 2-, and 3-column packing for `VariantGroups` in the streaming glyph catalog and variant-group specimen engine.

## [1.4.0] - 2026-12-31

### Added
- **Commercial Offset Prepress & Strict ISO 15930-7 PDF/X-4 (PR #25)**:
  - Upgraded `PdfStandard::PdfX4` export to strict ISO 15930-7:2010 compliance: 4-channel CMYK `prtr` ICC `GTS_PDFX` `/OutputIntents` with deduplicated `/DestOutputProfile`, `/DeviceCMYK` normalization, per-page CMYK transparency `/Group`, pure-black K-plate normalization (`convert_neutral_black_to_k`), uncompressed XMP (`pdfxid:GTS_PDFXVersion`, `xmp:MetadataDate`) synced with `/Info`, unconditional `/TrimBox` without `/ArtBox` conflict, automatic `/Link` annotation suppression, and attachment rejection.
  - Added Japanese double tonbo (`@page { marks: japanese; }`, `-sorane-marks-style: japanese`, CLI `--marks-style japanese`) drawn in `Separation /All` registration color, CMYK + spot color bars (`--color-bars`), and page info slugs (`--page-info`).
  - Added overprint control (`-sorane-overprint: auto | none | fill | stroke | all`), automatic K100% small-text overprint (`/ExtGState /OP /op /OPM 1`, `--no-overprint-black`, `--overprint-black-max-pt`), white-overprint suppression (`PF-08`), and ISO 19593-1 PDF Processing Steps OCG layers (`-sorane-processing-step: structural-cutting | varnish | white | ...` with `/OCProperties` & `/GTS_Metadata`).
  - Added native 4-channel CMYK JPEG passthrough (`/DCTDecode` + `/DeviceCMYK`), built-in GWG 2022 + ISO 15930-7 preflight (`preflight_pdf`, `preflight_fragment_tree`, `audit_pdfx4_bytes`, CLI `--preflight` / `--preflight-json` / `--strict-preflight`), and 2-up commercial imposition (`ImpositionMode::Spread` / `Booklet`, left/right binding, creep compensation, spine width, spine bleed clipping, dashed fold marks, CLI `--imposition` / `--binding` / `--creep-mm` / `--spine-width-mm` / `--no-first-page-alone`).
  - Added normative prepress specification [`docs/prepress-pdfx4-spec.md`](docs/prepress-pdfx4-spec.md).
- **Vertical Prepress Parity, WebPub/WASM Wiring, `/PageLabels`, Baseline Grid & Visual Expressiveness (PR #26)**:
  - Propagated `PaintColor` (`DeviceCMYK` / `Separation` spot), overprint, and ISO 19593-1 processing steps through vertical writing (`vertical-rl` / `vertical-lr` body, headings, ruby, double ruby, TCY, warichu, emphasis, leaders, containers).
  - Threaded `PrepressOptions` through WebPub, CLI `--webpub` / `sorane-mark.toml` project modes, and `@sorane/typeset` WASM (`options.prepress`, `preflightHtmlToJson`).
  - Added ISO 32000-1 `/Catalog /PageLabels` synchronization reflecting `@page` `counter(page, <style>)` and `counter-reset: page`.
  - Implemented CSS Line Grid Module Level 1 (`line-grid: create | match-parent`, `line-snap: none | baseline | contain`, `--sorane-baseline-grid`).
  - Added layout diagnostics (`horizontal-line-overflow`, `page-content-overflow`, `loose-justified-line`) and non-destructive DTP visual debug overlay (`PrepressOptions::debug_overlay`, CLI `--debug-layout`, `PF-10` PDF/X-4 warning).
  - Added `radial-gradient()`, `repeating-linear-gradient()`, `repeating-radial-gradient()` with native `DeviceCMYK` gradient stop preservation, deterministic vector `box-shadow` (drop, blur, `inset`), 2D `transform` + `transform-origin` (with imposition matrix conjugation), `overflow: hidden | clip`, and `word-spacing`.
- **Editorial Typography, CSS GCPM Bookmarks, PDF Viewer Preferences, Blend Modes, `clip-path` & `text-shadow` (PR #27)**:
  - Automatically emitted `/ViewerPreferences << /Direction /R2L >>` for `vertical-rl` / right-bound books and added `PdfPageLayout` (`/Catalog /PageLayout`), `PdfMetadata::with_page_layout`, CLI `--pdf-page-layout`, and WASM `options.pageLayout`.
  - Implemented CSS GCPM Level 3 PDF bookmark controls (`bookmark-level`, `bookmark-label` with `content()`/`attr()`/strings, `bookmark-state: open | closed`).
  - Implemented `::first-letter` drop caps (`float: left` L-shaped wraparound & inline raised initials), `::first-line` styling, `list-style-position: inside | outside` (including `list-style` shorthand), and CSS Multi-column §3.4 `column-width` calculation.
  - Implemented CSS `mix-blend-mode` (all 16 Compositing 1 modes via PDF `/ExtGState /BM`), `clip-path` (`inset()`, `circle()`, `ellipse()`, `polygon()` with `nonzero`/`evenodd` on blocks and images/SVGs), and `text-shadow` (deterministic `SemanticTag::Artifact`-tagged vector shadow runs).
- **Commercial Covers, Auto-TOC, General `target-counter(s)`, `[hidden]` & `sorane-mark` 1.2 CLI Wiring (PR #21, PR #22, PR #24)**:
  - Added full-bleed cover backgrounds, native `linear-gradient()`, image clipping, and typography polish.
  - Added UA `[hidden] { display: none; }` rule, general `target-counter()` / `target-counters()`, `<nav role="doc-toc" data-toc-auto>` automatic multi-pass TOC expansion, vertical `leader()`, and WebPub ID/matter propagation.
  - Wired `sorane-mark` 1.2 CLI flags (`--heading-numbers`, `--heading-number-depth`, `--heading-number-style`, `--frontmatter-roman-pages`, multi-level TOC).

### Fixed
- **EPUB 3.3 Conformance (PR #23)**:
  - Migrated HTML4 table `align` attributes to CSS and converted SVG `<foreignObject>` labels for strict W3C EPUBCheck compliance.

### Documentation
- Updated `docs/css-typesetting-spec.md`, `docs/prepress-pdfx4-spec.md`, `crates/sorane-typeset/README.md`, and `crates/sorane-typeset/wasm/README.md` for v1.4.0 capabilities.

## [1.3.0] - 2026-12-29

### Added
- **Pure Rust EPUB 3.3 Publishing for Technical Books & Japanese Vertical Writing (PR #19)**:
  - Added `sorane_typeset::epub` (`EpubOptions`, `EpubWritingMode`, `EpubChapter`, `EpubAsset`, `render_html_to_epub`, `render_chapters_to_epub`, `render_webpub_chapters_to_epub`, `render_webpub_manifest_file_to_epub_with_transform`, `render_webpub_directory_to_epub`) and `TypesetError::EpubEncode`.
  - Built a deterministic, zero-`unsafe` OCF ZIP container writer (`epub/zip.rs`) using `miniz_oxide` (reusing the version already in `Cargo.lock`), strict HTML5-to-XHTML5 serializer (`epub/xhtml.rs`) with deduplicated binary extraction of `data:` URI images, cross-chapter link rewriting, SVG mixed-case tag & SVG/MathML `xmlns` preservation, popup footnote tagging (`epub:type="noteref"`/`"footnote"`, DPUB-ARIA `role`), and heading outline extraction preserving Japanese full-width spaces (`U+3000`).
  - Built reflowable EPUB 3.3 stylesheets (`epub/css.rs`) for both general technical books (wrapping `<pre><code>`, responsive tables, figures, footnotes) and Japanese vertical writing (`vertical-rl`/`vertical-lr`, `page-progression-direction="rtl"`, `primary-writing-mode`, `-epub-*`/`-webkit-*` prefixes, `.tcy` tate-chu-yoko, `.bouten`/`.kenten` emphasis marks, ruby, horizontal `<pre>` islands, IVS preservation), with `@page` / `@media print` / Shadow DOM `:host` CSS sanitization and real CSS-cascade writing-mode detection.
  - Wired CLI EPUB output (`--format epub` or automatic `-o *.epub` detection without requiring font files, plus `--cover`, `--publisher`, `--rights`, `--epub-modified`, `--no-ncx`, `--no-epub-base-css`, and `--writing-mode vertical-rl|vertical-lr`) across Markdown, HTML, WebPub (`publication.json`), `sorane-mark.toml`, and legislation inputs.
  - Exposed `renderHtmlToEpub` and `renderWebPubToEpub` (plus `parse_epub_options_json` / `parse_epub_writing_mode`) in `@sorane/typeset` WebAssembly bindings (`src/wasm.rs`, `wasm/loader.mjs`, `wasm/loader.d.mts`).
- **W3C EPUBCheck CI Audit**:
  - Added `scripts/verify-epub-standards.sh` validating representative technical book and Japanese vertical (`vertical-rl` / `vertical-lr`) EPUB 3.3 fixtures for determinism, OCF ZIP/XML structure, and W3C `EPUBCheck v5.4.0` (`--failonwarnings`, 0 errors / 0 warnings), wired into the `epub-standards-audit` CI job.
- **OTC/TTC Collections, OpenType `locl`, Missing-Glyph Audit & Markdown Figures (PR #14)**:
  - Added `FontBundle::add_font_collection` / `add_named_font_collection` (sharing one `Arc<Vec<u8>>` across all faces), CLI `--font-collection` and `PATH:*` wildcard specs, and raised the explicit font container limit to 256 MiB for pan-CJK VF OTCs while preserving the 32 MiB cap for inline CSS data URIs.
  - Propagated BCP 47 `lang` tags to `rustybuzz::UnicodeBuffer::set_language` (`shape_run_full_lang` / `shape_run_vertical_full_lang`) for OpenType `locl` regional glyph variants.
  - Added `FragmentTree::audit_missing_glyphs` and CLI `--audit-glyphs` / `--fail-on-missing-glyphs` flags.
  - Promoted standalone captioned Markdown images to `<figure>`/`<figcaption>` and applied `{width=...}` / `{height=...}` image attribute blocks in the CLI.
- **WebPub Metadata & PDF/A-3 Attachment Propagation (PR #16)**:
  - Propagated chapter `<meta>` tags and explicit `PdfMetadata` / `--attach` associated files through WebPub PDF rendering (`render_webpub_chapters_to_pdf_with_metadata`, `render_webpub_manifest_file_with_transform_and_metadata`, `render_webpub_directory_to_pdf_with_metadata`).

### Fixed
- **Unpainted PDF Paths & Table Cell Rendering (PR #17, PR #18)**:
  - Skipped unpainted `DrawItem::Rect` / `RoundedRect` / `Path` items (`fill.is_none() && stroke.is_none()`) in `pdf/mod.rs` and stopped emitting no-op artifact rectangles for content-bearing table cells with explicit borders and no background fill in `layout/table.rs`, preventing `krilla::surface::Surface::draw_path` from defaulting to a solid black fill.
- **Fonts & Layout Fixes (PR #14)**:
  - Fixed Variable Font bold/regular family matching via `FontFaceEntry::supports_bold_style`.
  - Resolved chapter-relative cross-chapter links in `combine_webpub_chapters`.
  - Fixed named-page scope leak when `break-before: page` and `page: <name>` co-occur, prevented `TableCell` borders from leaking as inline rounded pills, and improved `keep_with_next` headroom.
- **EPUB 3.3 Conformance**:
  - Restricted `nav.xhtml` landmarks to spine items only (resolving EPUBCheck `RSC-011`) and stripped Shadow DOM `:host` / `:host(...)` selectors during EPUB CSS sanitization (resolving EPUBCheck `CSS-008`).

### Documentation
- Updated `README.md`, `crates/sorane-typeset/README.md`, and `crates/sorane-typeset/wasm/README.md` with EPUB 3.3 library, CLI, WASM, and `verify-epub-standards.sh` documentation as well as v1.3.0 font/WebPub features.

## [1.2.0] - 2026-12-28

### Added
- **Specification PDF Quality (C1–C4, PR #11)**:
  - Added rich table cell rendering (block flow, `<pre>`, SVG/raster images, per-side borders, explicit padding and font-size overrides).
  - Added all 16 `@page` margin boxes with borders and multi-line decorations.
  - Implemented `overflow-wrap` / `word-wrap` / `word-break` and `<pre>` wrapping.
  - Added PDF document metadata extraction and overrides across the library, CLI, and WASM (`v12_spec_pdf_quality.rs`).
- **PDF/A-3 Embedded Associated Files (C5, PR #13)**:
  - Added `PdfStandard::PdfA3b` and `PdfStandard::PdfA3bUa1`, `PdfAttachment`, `PdfAttachmentRelationship`, and CLI `--attach` flag for `/EmbeddedFiles` associated files (`v12_spec_pdf_quality.rs`).
- **CSS Fidelity (Track 1, PR #12)**:
  - Implemented `table-layout: fixed | auto`, `border-collapse: collapse | separate`, `border-spacing`, and table cell `vertical-align: top | middle | bottom`.
  - Implemented `text-transform` (`uppercase`, `lowercase`, `capitalize`, `full-width`), `white-space: pre-line`, `quotes` / `<q>` nesting (`open-quote` / `close-quote`), `visibility: hidden` (reserving space while allowing `visibility: visible` children), `aspect-ratio` (replaced images, auto-height blocks, `taffy` flex/grid items), and `footnote-display: inline | compact` horizontal packing (`v12_track1_css_fidelity.rs`).
- **Vertical Headnotes & PDF/UA-1 Table Structure Tags (Track 2, PR #12)**:
  - Placed vertical-mode `float: sidenote` notes in the top margin (頭注) with X-axis collision avoidance in both `vertical-rl` and `vertical-lr` and narrow-margin fallback to the bottom footnote area.
  - Added `#[non_exhaustive]` `SemanticTag::TableCaption` and `SemanticTag::TableFooterBackground` variants and updated `pdf/mod.rs` to emit PDF/UA-1 `Tag::Caption` as the first child of `Tag::Table` (even for `caption-side: bottom`) and group rows into `Tag::THead`, `Tag::TBody` (preserving `<th scope="row">`), and `Tag::TFoot` (including multi-page repeating footers and empty/hidden footer rows) (`v12_track2_vertical_sidenote_pdfua_table.rs`).
- **Spec Conformance Guard (Track 3, PR #12)**:
  - Added `crates/sorane-typeset/tests/v12_track3_spec_conformance.rs` verifying that every CSS property documented in `docs/css-typesetting-spec.md` is explicitly categorized as implemented or graceful-default, plus a cascade roundtrip smoke test for core and v1.2 properties.

### Changed
- **Internal Refactoring (PR #10)**:
  - Split `src/pdf.rs` into `src/pdf/mod.rs` and `src/pdf/pdfx4.rs`, unified `InlineStyleCtx::from_style`, and refreshed `Cargo.lock`.
- **Pagination Performance (Track 3, PR #12)**:
  - Added lock-free ASCII glyph coverage bitmasks (`u128`), allocation-free `simple_shapes` cache lookup for default features/variations, zero-allocation `measure_run_advance_full`, single-pass finalized run shaping in `PendingLine::finish`, document-wide `ShapingSession` reuse on `Paginator`, and removed hot-loop `LayoutBox::clone()` calls.
  - Improved `bench_corpus` (`--release`) pagination with bit-identical PDF output (`92799`, `89187`, `1425083` bytes): `long-book-300p` (330 pages, 3 passes) pagination `437.19 ms → 162.25 ms` (2.70×), total `693.35 ms → 298.91 ms` (2.32×); `horizontal-book` pagination `14.09 ms → 5.09 ms`; `vertical-ja-book` pagination `6.03 ms → 1.72 ms`.

### Fixed
- **Release CI (Track 3, PR #12)**: Moved `aarch64-apple-darwin` release builds in `.github/workflows/release.yml` from `macos-15-intel` to native `macos-15` runners to prevent Intel runner queue contention and cancellations.

### Documentation
- Synchronized `docs/css-typesetting-spec.md` and `crates/sorane-typeset/README.md` with the Track 1–3 changes.

## [1.1.0] - 2026-12-28

### Added
- **PDF Standards Verification & Prepress CLI (Step 1)**:
  - Added `--cmyk-profile PATH` (regular-file check and 16 MiB read cap) and `--output-intent-name NAME` flags to `sorane-typeset` CLI for `PDF/X-4` output.
  - Added `scripts/verify-pdf-standards.sh` running `veraPDF` (`2b`/`4`/`ua1`/`2b+ua1`) and an ISO 15930-7 `PDF/X-4` structural audit across horizontal, vertical Japanese, and CMYK fixtures, wired into the CI `pdf-standards-audit` job (`--require-verapdf`).
  - Added `crates/sorane-typeset/tests/v11_standards_and_quality_audit.rs` (offline PDF standards matrix and 7-archetype corpus visual/geometric audit) and `crates/sorane-typeset/examples/bench_corpus.rs` (`--json` release benchmark baseline).
- **Table Completeness, Vertical `lang`/Sidenotes & JLREQ Refinements (Step 2)**:
  - Added `CaptionSide` (`ComputedStyle::caption_side`) and `<caption>` / `caption-side: top | bottom | block-start | block-end` support across horizontal tables and vertical-mode horizontal-island tables.
  - Added repeating `<tfoot>` pagination with non-final copies tagged as PDF/UA-1 `Artifact`, `<colgroup>`/`<col>` and single-column cell width hints, and shared horizontal-island table layout in vertical writing mode.
  - Propagated per-run `lang` through vertical shaping (including vertical comparison tables) to PDF/UA-1 `/Lang` tags, and extracted `float: sidenote` from vertical inline flow.
  - Refined JLREQ character tables for double-prime quotes (`U+301D`–`U+301F`), ideographic iteration mark (`U+303B`), and vertical kana repeat marks (`U+3033`/`U+3034` + `U+3035`).
  - Added `crates/sorane-typeset/tests/v11_step2_tables_vertical_jlreq.rs`.

### Fixed
- Disabled `ImageInterpolation` (`!is_validated`) on embedded PNG/JPEG/WebP images under validated PDF standards (`PDF/A-2b`, `PDF/A-4`, `PDF/UA-1`), fixing `veraPDF` `ValidationError::ImageInterpolation`.
- Always emitted `/TrimBox` on `PDF/X-4` pages even without `bleed`/`marks`, emitted uncompressed XMP metadata (`pdfxid:GTS_PDFXVersion`, deterministic IDs, `/ModDate`), and stripped duplicate PDF dictionary entries when appending `/OutputIntents`.
- Enforced monotonic `PDF/UA-1` heading levels (Clause 7.4.2) and tagged decorative container `accent_bar` rules as `SemanticTag::Artifact`.

### Documentation
- Synchronized `docs/css-typesetting-spec.md`, `examples/legislation/README.md`, `crates/sorane-typeset/README.md`, and `crates/sorane-typeset/wasm/README.md` with the v1.0.0 and v1.1.0 implementation.

## [1.0.0] - 2026-12-28

### Security
- Enforced `#![forbid(unsafe_code)]` at both library (`src/lib.rs`) and CLI (`src/bin/sorane-typeset.rs`) crate roots.
- **CSS & Selector Hardening**:
  - Eliminated exponential "billion laughs" DoS and infinite cycles in `resolve_vars` via active-variable cycle detection and a 16 KiB resolved-byte budget; rejected non-finite length tokens and bounded `calc()`/`min()`/`max()` recursion (`MAX_MATH_EXPR_DEPTH = 32`).
  - Bounded `@media`/`@layer` nesting (`MAX_AT_RULE_NESTING = 32`), `:not`/`:is`/`:where` nesting (`MAX_SELECTOR_NESTING = 16`), complex selector length (`MAX_SELECTOR_PARTS = 32`), and backtracking steps (`MAX_SELECTOR_MATCH_STEPS = 4096`); eliminated `i32::MIN % -1` panic in `:nth-child(an+b)` via `i64`.
  - Eliminated unbounded recursion in `parse_spot_color` and `i32::MIN` overflow in cyclic `@counter-style` modulo arithmetic.
  - Clamped `font-size` (`0.5..=1000.0` pt), `@page` dimensions (`18.0..=14400.0` pt), `leader()` repeat counts (`<= 4096`), CSS Grid `repeat(auto-fit/auto-fill)` tracks (`<= 64`), SVG `<foreignObject>` `<tspan>` counts (`<= 1024`), and guarded all `.clamp(min, max)` calls against inverted bounds.
- **Fonts, OpenType `MATH` & Pagination Hardening**:
  - Bounded `@font-face` registration (`<= 64` rules, `<= 32 MiB` per font, `<= 64 MiB` total), pre-validated WOFF1/WOFF2 `totalSfntSize` headers before decompression, validated `fvar` axis bounds, and bounds-checked `FontBundle::metrics` face IDs.
  - Bounded OpenType `MATH` coverage/variant/assembly allocations (`<= 4096` / `256`) with slice validation before `Vec::with_capacity`.
  - Eliminated an infinite pagination loop in `emit_lines_paginated` when orphan deferral exceeded `MAX_PAGES`.
- **WebPub, PDF & WASM Hardening**:
  - Escaped single quotes (`&#39;`) in `escape_html_attr` and escaped rewritten `href` values in `rewrite_chapter_hrefs`, preventing HTML attribute injection.
  - Enforced bounded file reads (`32 MiB` per text file, `64 MiB` cumulative local images, `2,048` chapters), canonical-path image caching, and HTML comment skipping (`<!--...-->`) in `webpub.rs`.
  - Validated finite coordinates/font sizes in `pdf.rs`, returned errors on invalid pages instead of silently shifting outline/anchor indices, hardened `escape_pdf_literal` and external link scheme validation, and consulted the PDF `xref` table when locating `/Catalog` for PDF/X-4 `/OutputIntents`.
  - Bounded WASM `cmyk_profile_base64` decoding (`<= 16 MiB`), capped the JS loader module cache (`<= 16`), and made `FontBundleHandle.free()` idempotent with post-free guards.
- Added security regression suite `crates/sorane-typeset/tests/v1_security_hardening.rs`.

### Changed
- Marked public extensible enums `#[non_exhaustive]` (`TypesetError`, `FontRole`, `PdfStandard`, `PathCommand`, `ImageFormat`, `SemanticTag`, `DrawItem`) for strict SemVer `1.x` forward compatibility.
- Consolidated 5 duplicated `data:` URI image decoders across layout into a single bounded `decode_image_data_uri` (`<= 16 MiB`), deduplicated `@font-face` stylesheet font merging via `FontBundle::effective_for_stylesheet`, and reused `find_ascii_ci` / `find_html_tag_end` in `svg_compat.rs`.
- Added `pageBreakBefore?: string` and `[Symbol.dispose]?(): void` to `wasm/loader.d.mts`, updated `sorane-mark` dependency to `1.0` (`dev-dependencies` `sorane-xml` to `1.0`), and updated `SECURITY.md`, crate metadata, and SBOM/WASM scripts for `v1.0.0`.

## [1.0.0-rc.1] - 2026-12-28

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
