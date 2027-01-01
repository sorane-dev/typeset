# sorane-typeset

A browser-independent, deterministic, Pure Rust CSS Paged Media typesetting, PDF, and EPUB 3.3 engine (`MIT OR Apache-2.0`).

`sorane-typeset` parses HTML5, CSS Paged Media / GCPM, Presentation MathML, and W3C / Vivliostyle Web Publications (`publication.json`) directly into deterministic PDF or reflowable EPUB 3.3 bytes. The engine runs offline and uses caller-supplied fonts.

## Design Guarantees

- **Crate license** — `MIT OR Apache-2.0`. See [License](#license) for dependency information.
- **Byte-identical determinism**: identical inputs, stylesheets, and explicit font bytes produce byte-identical `FragmentTree` JSON, PDF, and EPUB 3.3 output across native and `wasm32-unknown-unknown`.
- **No implicit system font scanning**: fonts are supplied explicitly via `FontBundle`, inline `@font-face` (`data:` base64 URIs / `local(...)`), or CLI `--auto-fonts` at the binary boundary only (EPUB output requires no fonts).
- **Hardened offline parsing**: embedded SVGs block local filesystem reads via `<image href>` and nested SVG/SVGZ data URIs (allowing bounded inline raster images up to 8 MiB), WebPub manifest file resolution enforces `canonicalize`-based directory containment against symlink escapes, font registration validates OpenType `head`/`maxp`/shaper integrity up front, and DOM/CSS/MathML/box-tree/layout traversals enforce bounded recursion depth, table-span clamping, and page-count caps.
- **Long-book scalability & stable IR**: indexed CSS selector bucketing, `OnceLock`-cached UA styles, 32k shaping cache, and $O(1)$ speculative snapshot undo scale cleanly to 300–1,000+ page books with a versioned `FragmentTree` schema (`IR_SCHEMA_VERSION = 1`).
- **WASM-first**: ships both `full` (default features: `svg` + `hyphenation`) and `compact` (`--no-default-features --features wasm`) builds with a TypeScript/JS wrapper in [`wasm/`](wasm/README.md).

## Capabilities

| Area | Implemented Features |
| --- | --- |
| **CSS Paged Media & GCPM** | `@page` (`:first`, `:left`, `:right`, `:blank`, named pages), 16 margin boxes with automatic running header fit (`-sorane-running-fit: shrink \| ellipsis`, `text-overflow: ellipsis`), `string-set` & `string()` policies (`first`/`start`/`last`/`first-except`), `position: running()` / `content: element()`, general scoped CSS Counters (`counter-reset`/`counter-set`/`counter-increment`), CSS Counter Styles Level 3 (`@counter-style` with `cyclic`/`fixed`/`symbolic`/`alphabetic`/`numeric`/`additive`/`extends`, `range`/`pad`/`negative`/`fallback`, Japanese built-ins `hiragana`/`katakana`/`hiragana-iroha`/`katakana-iroha`, `list-style-type` & `list-style-position: inside \| outside`), `target-counter()`/`target-counters()`, `target-text()` (`content`/`before`/`after`/`first-letter`), horizontal & vertical `leader()`, `<nav role="doc-toc" data-toc-auto>` automatic multi-pass TOC expansion, GCPM PDF bookmarks (`bookmark-level`/`bookmark-label`/`bookmark-state`), multi-pass convergence |
| **Pagination & Containers** | Fragmentation-first pagination, `break-before`/`after`/`inside: avoid` (snapshot-and-retry), `recto`/`verso` spread breaks & `@page :blank` master application, spine-spanning double-page spread figures (`-sorane-spread-span: both` / `.sorane-spread-figure`, LTR & `vertical-rl`), commercial book structure & signature planner (`analyze_book_structure`, `--book-plan`), visual revision diff & redline proof PDF (`diff_fragment_trees`, `build_revision_proof_tree`, `--diff-against`/`--diff-pdf`), `orphans`/`widows`, `box-decoration-break: slice \| clone`, multi-page container chrome (horizontal & vertical), horizontal & vertical `column-count`/`column-width`/`column-gap`/`column-rule`/`column-span: all`/`column-fill: balance \| auto`, CSS Line Grid (`line-grid: create \| match-parent`, `line-snap: none \| baseline \| contain`, `--sorane-baseline-grid`), page floats (`top`/`bottom`/`block-start`/`block-end`), inline floats (`float: left \| right` wraparound + `clear`), local positioning (`position: relative \| absolute`), `overflow: hidden \| clip` |
| **Sizing & Expressiveness** | `var()` custom properties (case-insensitive), `border-style` (`solid`/`dashed`/`dotted`/`double`), per-corner `border-radius` (1–4 values & individual corners), `background-image` (`linear-gradient()`/`radial-gradient()`/`repeating-*-gradient()` with native CMYK stops & `url(data:...)`), deterministic vector `box-shadow` (drop, blur, `inset`), 2D `transform` + `transform-origin`, `mix-blend-mode` (all 16 PDF `/BM` modes), `clip-path` (`inset()`/`circle()`/`ellipse()`/`polygon()`), `text-shadow` (`Artifact`-tagged vector runs), `::first-letter` drop caps & `::first-line` styling, per-side accent borders, CSS-faithful headings, `width`/`min-width`/`max-width`/`margin: auto` centering, `aspect-ratio`, `visibility: hidden`, `text-transform`, `white-space: pre-line`, `quotes` / `<q>` nesting, `line-height`/`text-indent`/`letter-spacing`/`word-spacing`, `text-align: justify` (Latin & CJK), Knuth-Plass & balanced paragraph breaking (`text-wrap: pretty \| balance \| nowrap`), Pure Rust Liang hyphenation (`hyphens: auto \| manual \| none` + `&shy;`), optical margin alignment (`hanging-punctuation`), inline chips & `text-decoration` (`solid`/`double`/`dotted`/`dashed`/`wavy`, `text-decoration-color`, `text-underline-position: auto \| under \| left \| right`, `text-underline-offset`, `text-decoration-thickness`, `margin-trim`) |
| **Tables, Flex/Grid, Footnotes & Sidenotes** | `table-layout: fixed \| auto`, `border-collapse: collapse \| separate`, `border-spacing`, cell `vertical-align: top \| middle \| bottom`, content-driven column widths, `<colgroup>`/`<col>` & single-column cell width hints, `<caption>` / `caption-side: top \| bottom`, `colspan`/`rowspan`, repeating `<thead>` and `<tfoot>` (non-final `<tfoot>` copies tagged as PDF/UA-1 `Artifact`), shared horizontal-island table layout in vertical mode, `taffy` sub-layout with row-band pagination for tall Flex/Grid containers, `float: footnote` & multiple named footnote streams (`float: footnote(<name>)`, `data-footnote-stream`, independent numbering & grouped page-bottom sections) with `@footnote` area shrinking, `footnote-display: block \| inline \| compact` horizontal packing, and `footnote-policy: auto \| line`, outer-margin sidenotes (`float: sidenote`, plus vertical-mode top-margin headnotes / 頭注 with X-axis collision avoidance and narrow-margin bottom-footnote fallback), back-of-book index generation (`data-index` / `data-index-sub` / `data-index-sort`, `role="doc-index"`, JIS X 4061 Japanese Gojuon auto-grouping & reading normalization with `data-index-group="none"` opt-out, deduplication, page-range compression, clickable internal links, multi-pass convergence) |
| **Fonts, Variable Fonts, BiDi & Code Highlighting** | Pure Rust `harfrust 0.16` (HarfBuzz 15.2 port, native 32-bit `GlyphId`) + `skrifa 0.50` shaping, role fonts (`Regular`/`Bold`/`Italic`/`BoldItalic`/`Mono`/`CjkFallback`), OTC/TTC collection loading (`add_font_collection`, `--font-collection`, `PATH:*`), named font families (`add_named_font`, `add_family_alias`, OpenType `name` lookup), WOFF/WOFF2 decoding (`wuff`), inline `@font-face` with `unicode-range` composite families and metric overrides (`size-adjust`/`ascent-override`/`descent-override`/`line-gap-override`/`-sorane-baseline-shift`), Variable Fonts (`fvar` axis parsing, horizontal & vertical `font-variation-settings`, `font-optical-sizing: auto \| none`, continuous `wght` mapping, bold family matching, `krilla` variable font instancing), OpenType `COLR` v0/v1 & `SVG ` color glyph vector rendering, `FontFormatCapabilities` (`CFF2`/`COLR`/`SVG `/`sbix`/`CBDT`/`fvar`/`avar` v2/Beyond 64K) + GID > 65,535 vector outline bridge, OpenType `locl` language-tag shaping, `font-feature-settings` & `font-variant-*` (`liga`/`tnum`/`pnum`/`jp04`/`palt`/`vpal`/`halt`/`vhal`/`vkrn`/`ruby`/etc.), missing-glyph auditing (`FragmentTree::audit_missing_glyphs`, `--audit-glyphs`, `--fail-on-missing-glyphs`), Pure Rust UAX #9 BiDi (`dir="rtl"`, `direction`, `unicode-bidi`, bracket mirroring, RTL shaping, L2 visual reordering), lock-free ASCII coverage bitmask, reusable document-wide `ShapingSession`, zero-allocation run measurement & deterministic shaping cache, syntax-highlighted `<pre><code>` preserving `.hl-*` colors, styles, and diff backgrounds |
| **Pure Rust 2D MathML** | OpenType `MATH` v1.0 table parser (`MathConstants`, `italicsCorrection`, `topAccentAttachment`, `MathKern` 4-corner staircase script kerning, `MathVariants` with safe geometric fallbacks), `<mfrac>` (incl. `linethickness="0"` binomials), `<msup>`/`<msub>`/`<msubsup>`/`<mmultiscripts>`, `<msqrt>`/`<mroot>`, `<munder>`/`<mover>`/`<munderover>` (`movablelimits`), `<mtable>`/`<mtr>`/`<mlabeledtr>` (flush-right/left equation numbering)/`<mtd>`, automatic multi-line display math operator breaking, `<mfenced>`, `<mspace>`, `<mphantom>`, `<merror>`, `<menclose>`, `<semantics>`, stretchy vector delimiters, large-operator axis centering, Plane-1 Mathematical Alphanumeric fallback (`U+1D400..=U+1D7FF`) |
| [Japanese legislation](../../examples/legislation/README.md) | Vertical columns with rules, hanging article labels, repeating comparison headers (supporting embedded images/SVG, nested tables, and cell footnotes without horizontal fallback) and a CLI for five legislative papers from one `.law.json` manuscript |
| **Japanese Vertical & Horizontal JLREQ** | `vertical-rl` RTL spread parity (`:left`/`:right`) & `vertical-lr` left-to-right vertical progression, vertical `@page` margin boxes (小口柱・縦中横ノンブル, §2.6), OpenType `vert` & `ruby` GSUB with UAX #50 `Tr` 90° fallback, OpenType `BASE`/`OS/2` sideways Latin central baseline alignment (§3.2.1), Format 14 IVS & combining kana (`U+3099`/`U+309A`) preservation, tate-chu-yoko (`text-combine-upright: all \| digits`), upright right-shoulder vertical footnote aijirushi (合印, §4.2.5), styled bousen (`solid`/`double`/`dotted`/`dashed`/`wavy`, left/right) & horizontal/vertical emphasis marks (`text-emphasis-position`/`text-emphasis-color`, §3.3.9 punctuation suppression, ruby opposite-side collision avoidance), extended JLREQ Appendix A classes (`cl-01`–`cl-26`), `line-break: strict \| normal \| loose \| anywhere` & `hanging-punctuation`, `-sorane-widow-chars` final-line orphan prevention, `-sorane-mojigumi-preset` (`standard`/`yakumono-hankaku`/`gyomatsu-hankaku`/`gyomatsu-zenkaku`), consecutive punctuation compression (§3.1.4), line-start & paragraph-start opening bracket kerning (§3.1.5, `-sorane-paragraph-start-bracket`), post-divided-punctuation spacing (§3.1.7), 3-stage push-in & priority justification (§3.8.2–§3.8.4), CSS Text 4 `text-spacing-trim` (`normal`/`space-all`/`space-first`/`trim-start`/`trim-all`) & `text-autospace`, horizontal & vertical warichu with line-end splitting & auto-brackets (§3.4, `-sorane-warichu-brackets`), vertical & horizontal 2-tier & dual-sided `<rtc>` ruby (`ruby-position`, `ruby-align`, `ruby-overhang: auto \| none`, `ruby-merge: separate \| collapse \| auto`, line-start/end flush alignment, line-splitting §3.3.3–§3.3.5), gyodori (`-sorane-gyodori`, `-sorane-gyodori-trim`), jidori (`-sorane-jidori`), figure grid snapping (§4.1.6–§4.3.3), vertical Kanbun Kundoku (返り点・送り仮名・竪点 + Unicode `U+3190..=U+319F`), vertical per-run `/Lang`, full vertical prepress parity, vertical `float: sidenote` top-margin headnotes (頭注), horizontal islands (`<pre>`, `<table>`, `<svg>`, `<math display="block">`) |
| **Commercial Print & PDF Standards** | Strict ISO 15930-7 `PDF/X-4` & ISO 15930-9 `PDF/X-6` (`%PDF-2.0`, ICC v4.4 CMYK `prtr` `GTS_PDFX` `/OutputIntents`, `/DeviceCMYK` normalization, pure-black K normalization, per-page CMYK `/Group`, uncompressed XMP synced with `/Info`, `audit_pdfx4_bytes`/`audit_pdfx6_bytes`), Pure Rust ICC RGB→CMYK CMM (`mft1`/`mft2`/`mBA `, 4 rendering intents + Adobe BPC, vector/gradient/FlateDecode raster separation, `--convert-rgb-to-cmyk`), single-plate C/M/Y/K proofs (`--separation-plate`), TAC & overprint heatmap (`--tac-heatmap`), standalone HTML preflight certificate (`--preflight-report-html`), Japanese double tonbo (`marks: japanese`, `Separation /All`), color bars & page info slugs, overprint (`-sorane-overprint`, automatic K100% small-text overprint, `PF-08` white-overprint guard), ISO 19593-1 PDF Processing Steps OCG layers (`-sorane-processing-step`), native 4ch CMYK JPEG passthrough, 2-up `spread`/`booklet` imposition (left/right binding, creep, spine width, dashed fold marks, multi-signature `--signature-pages` & stepped spine `--collation-marks`), built-in GWG 2022 preflight (`PF-01`–`PF-10`), non-destructive DTP debug overlay (`--debug-layout`), `/PageLabels` sync, automatic `/ViewerPreferences /Direction /R2L` & `/PageLayout`, Tagged PDF (`/StructTreeRoot` with `Table` → `Caption`/`THead`/`TBody`/`TFoot`, `L`/`LI`/`Lbl`/`LBody`, `Formula`, monotonic heading levels, `Artifact` tagging, per-element `/Lang`), `PDF/A-2b`, `PDF/A-3b` (`--attach`), `PDF/A-4` (PDF 2.0), `PDF/UA-1`, and `veraPDF` + ISO 15930-7 CI audit (`scripts/verify-pdf-standards.sh`) |
| **EPUB 3.3 Publishing** | Pure Rust deterministic OCF ZIP writer, strict XHTML5 serializer with deduplicated binary image extraction, cross-chapter link rewriting, SVG & MathML `xmlns`/manifest `properties`, popup footnotes (`epub:type="noteref"`/`"footnote"`), OPF 3.3 + `nav.xhtml` + EPUB 2 `toc.ncx` + cover page, reflowable stylesheets for general technical books (wrapping `<pre><code>`, tables, figures) and Japanese vertical writing (`vertical-rl`/`vertical-lr`, `page-progression-direction="rtl"`, `-epub-*`/`-webkit-*` prefixes, `.tcy`/`.sorane-tcy`, `.bouten`/`.sorane-emphasis`, `.sorane-warichu`, Kanbun classes, ruby, horizontal `<pre>` islands, IVS preservation), audited with W3C `EPUBCheck` (`scripts/verify-epub-standards.sh`) |
| **Multi-chapter WebPub** | `publication.json` manifest loading, chapter metadata & prepress propagation, and rendering to both PDF (`render_webpub_directory_to_pdf_with_prepress`) and EPUB 3.3 (`render_webpub_directory_to_epub`) |

## Rust Library Usage

```rust
use sorane_typeset::{
    epub::{EpubOptions, EpubWritingMode, render_html_to_epub},
    font::{FontBundle, FontRole},
    pdf::PdfOptions,
    render_html_to_pdf,
};

let mut fonts = FontBundle::new();
fonts.add_font(FontRole::Regular, std::fs::read("DejaVuSans.ttf")?, 0)?;
fonts.add_font(FontRole::CjkFallback, std::fs::read("ipag.ttf")?, 0)?;

let html = r#"<!doctype html><html lang="ja"><body><h1>Hello</h1><p>組版テスト</p></body></html>"#;
let (_fragment_tree, pdf_bytes) = render_html_to_pdf(html, &[], &fonts, &PdfOptions::default())?;
std::fs::write("out.pdf", pdf_bytes)?;

// Publish the same source to deterministic EPUB 3.3 (no fonts required)
let mut epub_opts = EpubOptions::default();
epub_opts.writing_mode = EpubWritingMode::VerticalRl;
let epub_bytes = render_html_to_epub(html, &[], &epub_opts)?;
std::fs::write("out.epub", epub_bytes)?;
```

## CLI Usage (`--features cli`)

```sh
# Render Markdown to PDF using common OS fonts
cargo run --locked -p sorane-typeset --features cli -- --auto-fonts --highlight --page-size A4 -o out.pdf page.md

# Explicit deterministic fonts + named font family + IR JSON dump
cargo run --locked -p sorane-typeset --features cli -- \
  --font-regular DejaVuSans.ttf \
  --font-cjk ipag.ttf \
  --font-family "Body=DejaVuSerif.ttf" \
  --writing-mode vertical \
  --page-size JIS-B5 \
  --pdf-page-layout two-page-right \
  --dump-ir layout.json \
  -o book.pdf book.md

# Render a W3C / Vivliostyle WebPub directory (supports both .html and .md chapters)
cargo run --locked -p sorane-typeset --features cli -- --webpub --auto-fonts -o book.pdf examples/publication-book/

# Render a sorane-mark project directly from sorane-mark.toml ([publication] + Mermaid SVGs)
cargo run --locked -p sorane-typeset --features cli -- --auto-fonts --allow-safe-html -o book.pdf path/to/sorane-mark.toml

# Compare two editions and keep the clean book, proof, review and page changes separate
sorane-typeset --auto-fonts --diff-against previous/ --diff-html review.html \
  --diff-pdf redline.pdf --diff-json changes.json -o current.pdf revised/

# Publish a general technical book (Markdown, WebPub, or sorane-mark.toml) to EPUB 3.3 (no fonts needed)
sorane-typeset book/ --highlight --cover cover.png --publisher "Sorane Press" -o tech-book.epub

# Publish a Japanese vertical-rl book to EPUB 3.3
sorane-typeset novel.md --writing-mode vertical-rl --lang ja --allow-safe-html -o novel.epub

# Stream standalone HTML from stdin to PDF on stdout
cat page.html | sorane-typeset --from html --auto-fonts - -o - > page.pdf

# Emit commercial offset PDF/X-4 with Japanese double tonbo, color bars, booklet imposition & preflight
sorane-typeset --auto-fonts \
  --pdf-standard pdf-x4 \
  --cmyk-profile path/to/JapanColor2001Coated.icc \
  --output-intent-name "Japan Color 2001 Coated" \
  --marks-style japanese --color-bars --page-info \
  --imposition booklet --binding right \
  --preflight --strict-preflight \
  -o prepress.pdf doc.html
```

### Reviewing a revision

Open `review.html` locally. The body view matches unchanged lines across page
boundaries. It groups changes under level-one headings and separates recognized
contents and index headings. Check the page view for changes to art, style and
position. A line wrap can still produce a text candidate. Use the layout tab
to see findings in the revised book. Page numbers are physical and start at one.

Both editions use the same CLI options and fonts. Each resolves chapters, styles
and assets from its own WebPub manifest or Sorane Mark project. Keep any linked
PDFs next to the review. The HTML includes text from both editions. Treat the
file and exported notes as manuscript material.

Use “Link to this item” to bookmark a candidate within this report. The fragment
contains only a generated item ID. Regenerating the report may reassign IDs.

Export decisions, notes and optional active time as JSON before closing the tab.
Importing checks that the saved file belongs to this comparison. Nothing is
uploaded. The timer pauses when the tab is hidden. Record time in external
editing tools separately.

Run `scripts/verify-pdf-standards.sh` to validate generated `PDF/A-2b`, `PDF/A-4`, `PDF/UA-1` (via `veraPDF`), and `PDF/X-4` (ISO 15930-7 structural audit) outputs, `scripts/verify-epub-standards.sh` to validate generated technical and Japanese vertical EPUB 3.3 outputs (via W3C `EPUBCheck`), and `cargo run --release -p sorane-typeset --example bench_corpus -- --json` to record release benchmark timings.

## WebAssembly (`@sorane/typeset`)

Build both `full` and `compact` bundles with `crates/sorane-typeset/wasm/build.sh` and verify native/WASM byte-identical parity with:

```sh
node scripts/test-typeset-wasm.mjs <wasm-out-dir> target/debug/sorane-typeset
node scripts/test-typeset-wasm.mjs <wasm-out-dir> target/debug/sorane-typeset --compact
```

See [`wasm/README.md`](wasm/README.md) for the JavaScript/TypeScript API (`addFont`, `addNamedFont`, `renderHtmlToPdf`, `renderWebPubToPdf`, `preflightHtmlToJson`, `renderHtmlToEpub`, `renderWebPubToEpub`).

## `sorane-preview` Integration

`sorane-preview` (provided by [`sorane-dev/mark`](https://github.com/sorane-dev/mark)) exposes `GET /<token>/export.pdf` (and an **Export PDF** button in the header toolbar) that renders the active document (including live `--editor-sync` overlays, `audience`, and `target` overrides) into standalone HTML and pipes it through the `sorane-typeset` CLI binary:

```sh
cargo build --locked -p sorane-typeset --features cli
# From a sorane-dev/mark checkout:
cargo run --locked --features preview-server --bin sorane-preview -- \
  --watch --typeset-bin /path/to/typeset/target/debug/sorane-typeset --pdf-page-size A4 examples/preview.md
```

Additional flags: `--pdf-writing-mode horizontal|vertical`, `--pdf-font-regular`, `--pdf-font-bold`, `--pdf-font-italic`, `--pdf-font-bold-italic`, `--pdf-font-mono`, and `--pdf-font-cjk`.

## Feature Flags

| Feature | Purpose |
| --- | --- |
| `default` (`svg`, `hyphenation`) | Embedded SVG rendering (`krilla-svg`/`usvg`) and Pure Rust Liang English hyphenation patterns (`hyphens: auto`) |
| `svg` | Embedded SVG rendering via `krilla-svg` and `usvg` |
| `hyphenation` | Built-in Pure Rust Liang English hyphenation pattern table (omitted in `--no-default-features` compact WASM builds) |
| `sea-line-break` | Dictionary-backed Thai/Lao/Khmer/Burmese line breaking via `icu_segmenter/auto` |
| `cli` | Builds the standalone `sorane-typeset` CLI binary (with optional `sorane-mark` Markdown input) |
| `wasm` | Exposes `wasm-bindgen` bindings for `wasm32-unknown-unknown` |

## License

Licensed under either the [MIT license](../../LICENSE-MIT) or the [Apache License, Version 2.0](../../LICENSE-APACHE), at your option.

Dependencies carry their own licenses. The locked dependency graph includes the MPL-2.0 packages `cssparser`, `cssparser-macros` (a procedural macro) and `dtoa-short`. To review the normal dependencies of the compact Wasm build, run the following from the repository root.

```sh
cargo tree --locked -e normal --target wasm32-unknown-unknown --no-default-features --features wasm --prefix none -f '{p} {l}' | sort -u
```
