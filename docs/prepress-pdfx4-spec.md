# Commercial Offset Prepress & PDF/X-4 Specification (`sorane-typeset`)

This document specifies the normative commercial offset printing capabilities of `sorane-typeset`, covering **ISO 15930-7:2010 (PDF/X-4:2010)** conformance, **Japanese double tonbo (日本式トンボ)** coordinate geometry, **Ghent Workgroup GWG 2022** sheetfed offset preflight rules, and CSS / Rust / CLI interfaces.

---

## 1. Normative References

- **ISO 32000-1:2008 / ISO 32000-2:2020** — PDF syntax, color spaces (`DeviceCMYK`, `ICCBased`, `Separation /All`), transparency groups (§11), Optional Content Groups (§8.11), overprint graphics state (`/OP`, `/op`, `/OPM`, §8.6.7), and Prepress Support (§14.11).
- **ISO 15930-7:2010 (PDF/X-4:2010)** — Complete exchange of printing data using PDF 1.6 with embedded CMYK `GTS_PDFX` `/OutputIntents`, live transparency, OCG layers (§6.16), and color-managed workflows.
- **ISO 19593-1:2018 / ISO 19593-1:2026 (PDF Processing Steps)** — Standardized Optional Content Group (`/Type /OCG`) metadata (`/GTS_Metadata << /GTS_ProcStepsGroup ... /GTS_ProcStepsType ... >>`) and overprint/spot-color interaction rules for non-printing finishing steps (`Structural/Cutting`, `Structural/Creasing`, etc.) and specialty print steps (`White`, `Varnish`, `Braille`, `Primer`).
- **Ghent Workgroup (GWG) 2022** — Commercial sheetfed offset preflight rules (image resolution, TAC limits, hairlines, spot color consistency, rich-black small text, white overprint prohibition).
- **Japan Color (ISO 12647-2)** & **JMPA J-PDF** — Japanese commercial offset color standards and Japanese double tonbo conventions.

---

## 2. CSS, Rust API, and CLI Interfaces

### 2.1 CSS Paged Media Extensions

```css
@page {
  size: A5;
  margin: 15mm;
  bleed: 3mm;                 /* `bleed: auto` resolves to 3mm for Japanese marks, 6pt for Western */
  marks: japanese;            /* Equivalent to `marks: crop cross; -sorane-marks-style: japanese;` */
}

/* Optional explicit style override while selecting corner-only or center-only marks: */
@page {
  marks: crop;
  -sorane-marks-style: japanese;
}

/* Native CMYK & Spot/Separation with CMYK alternate color space: */
.body-text { color: device-cmyk(0, 0, 0, 1); }
.brand-ink { color: spot("DIC 156", 100%, device-cmyk(0, 0.85, 0.9, 0)); }

/* Overprint control (inherited): auto | none | fill | stroke | all */
.overprint-fill { -sorane-overprint: fill; }
.knockout-black { -sorane-overprint: none; }

/* ISO 19593-1 PDF Processing Steps layer (inherited): */
.dieline {
  -sorane-processing-step: structural-cutting;
  border: 0.5pt solid spot(CutContour, device-cmyk(0%, 100%, 0%, 0%));
}
.spot-varnish {
  -sorane-processing-step: varnish;
  background: spot(SpotVarnish, device-cmyk(20%, 0%, 0%, 0%));
}
```

Supported `-sorane-processing-step` values include standard shortcuts (`structural-cutting`, `structural-creasing`, `structural-folding`, `structural-perforating`, `structural-partial-cutting`, `structural-gluing`, `structural-foil-stamping`, `structural-embossing`, `structural-debossing`, `structural-drilling`, `structural-bleed`, `structural-varnish-free`, `structural-ink-free`, `braille`, `dimensions`, `legend`, `white`, `varnish`, `primer`, `positions-hologram`, `positions-barcode`, `positions-content-area`, `positions-coding-marking`, `positions-imprinting`), explicit `Group/Type` syntax (e.g. `Structural/Cutting`), and `none` to clear an inherited layer.

### 2.2 Rust, WebPub, and WASM APIs

- `sorane_typeset::style::{MarkStyle, OverprintMode, ProcessingStep}`
- `sorane_typeset::inline::PaintColor::spot_cmyk(name, tint, c, m, y, k)` (supported in both horizontal and `vertical-rl` / `vertical-lr` writing modes, including ruby, tate-chu-yoko, warichu, and leaders)
- `sorane_typeset::layout::{BindingSide, ImpositionMode, ImpositionOptions, impose_fragment_tree}`
- `sorane_typeset::pdf::PrepressOptions` (builder methods: `.with_marks_style()`, `.with_color_bars()`, `.with_page_info()`, `.with_convert_neutral_black_to_k()`, `.with_overprint_black_text()`, `.with_overprint_black_max_size_pt()`, `.with_imposition()`, `.with_strict_preflight()`)
- `sorane_typeset::pdf::render_pdf_with_prepress(...)`
- `sorane_typeset::render_html_to_pdf_with_prepress(...)`
- `sorane_typeset::webpub::{render_webpub_chapters_to_pdf_with_prepress, render_webpub_manifest_file_with_transform_and_prepress, render_webpub_directory_with_transform_and_prepress, render_webpub_directory_to_pdf_with_prepress}` (also wired through CLI WebPub and `sorane-mark.toml` project builds)
- `sorane_typeset::wasm::{parse_pdf_options_metadata_and_prepress_json, preflight_html_to_json_js}` and JS/TS `@sorane/typeset` `options.prepress` / `preflightHtmlToJson(...)`
- `sorane_typeset::pdf::{preflight_fragment_tree, audit_pdfx4_bytes, preflight_pdf, PreflightReport, PreflightFinding, PreflightSeverity}`
- Automatic PDF `/Catalog /PageLabels` synchronization (`ISO 32000-1 §12.4.2`) whenever pages use `counter-reset: page` or non-decimal `@page` margin-box styles (`lower-roman`, `upper-roman`, `lower-alpha`, `upper-alpha`).

### 2.3 CLI Options

| Flag | Description |
|---|---|
| `--pdf-standard pdf-x4` | Emit strict ISO 15930-7:2010 PDF/X-4 output |
| `--cmyk-profile PATH` | 4-channel CMYK `prtr` ICC profile required for `pdf-x4` (up to v4.2) and `pdf-x6` (up to v4.4) |
| `--output-intent-name NAME` | `/OutputConditionIdentifier` (e.g. `"Japan Color 2001 Coated"`) |
| `--marks-style western\|japanese` | Override print mark convention |
| `--color-bars` | Emit CMYK + spot ink color patches in the top mark margin |
| `--page-info` | Emit a registration-color page info slug in the bottom mark margin |
| `--preserve-rgb-black` | Disable automatic neutral sRGB black/gray → K-plate normalization in `pdf-x4` |
| `--no-overprint-black` | Disable automatic K100% small-text fill overprint (`/op true /OPM 1`) in `pdf-x4` |
| `--overprint-black-max-pt PT` | Maximum font size (`pt`) eligible for automatic K100% text overprint (default `12`) |
| `--imposition none\|spread\|booklet` | Sheetfed 2-up press imposition (reader's spreads or saddle-stitch booklet signatures) |
| `--binding left\|right` | Physical binding edge (`left` = LTR horizontal / 左綴じ, `right` = Japanese vertical RTL / 右綴じ) |
| `--creep-mm MM` | Total outer-to-inner booklet shingling / creep compensation in `mm` (ノド補正, default `0`) |
| `--spine-width-mm MM` | Optional spine / gutter width in `mm` between left & right halves (背幅, default `0`) |
| `--no-first-page-alone` | Pair pages sequentially `(1,2), (3,4)` in `spread` mode (e.g. wrap-around covers) |
| `--signature-pages N` | Pages per booklet signature / 折り丁 (multiple of 4, e.g. `16`; splits large books into sequential signatures) |
| `--collation-marks` | Emit registration-color stepped spine collation marks (背丁) on the outer sheet of each signature |
| `--preflight` | Print commercial offset preflight summary to stderr |
| `--preflight-json PATH` | Write structured JSON `PreflightReport` |
| `--strict-preflight` | Abort export when any preflight `Error` is detected |

---

## 3. ISO 15930-7 (PDF/X-4:2010) Conformance Checklist

| ID | Clause | Requirement Enforced by `sorane-typeset` |
|---|---|---|
| **X4-01** | §6.1 | `%PDF-1.6` file header |
| **X4-02** | §6.15 | No `/Encrypt` dictionary |
| **X4-03** | §6.1 | Deterministic 2-element trailer `/ID [<id1> <id2>]` |
| **X4-04** | §6.15 | No `/EmbeddedFiles` or `/AF` (rejected when attachments are supplied) |
| **X4-05** | §6.14/§6.15 | No JavaScript, `/OpenAction`, multimedia, or interactive form actions |
| **X4-06** | §6.1 | No `/LZWDecode` or external stream filters |
| **X4-07** | §6.10 | Every `/Type /Page` defines `/TrimBox` and omits `/ArtBox` |
| **X4-08** | §6.10 | Strict nesting: `TrimBox ⊆ BleedBox ⊆ MediaBox` |
| **X4-09** | §6.10 | Positive finite `/TrimBox` dimensions |
| **X4-10** | §6.2.2 | Single `/OutputIntents` entry with `/S /GTS_PDFX` |
| **X4-11** | §6.2.2 | Embedded `/DestOutputProfile` (`/N 4`) validated as ICC `acsp` / `CMYK` / `prtr` / version `<= 4.2`, deduplicated across the file |
| **X4-12** | §6.2.4 | No uncalibrated `/DeviceRGB` under a CMYK OutputIntent (`ICCBased` sRGB for remaining RGB) |
| **X4-13** | §6.2.4.2 | CMYK objects matching OutputIntent normalized to `/DeviceCMYK`; neutral sRGB black/gray normalized to single-plate K by default |
| **X4-14** | §6.2.4.4 | Consistent alternate color space & tint transform per spot colorant; printer marks use `/Separation /All` |
| **X4-15** | §6.2.6 | No non-identity transfer functions (`/TR`/`/TR2`) or custom halftones (`/HT`) |
| **X4-16** | §6.3 | All used fonts embedded (subset or full) |
| **X4-17** | §6.2.7 | Image `/Interpolate` disabled (`false`) |
| **X4-18** | §6.1 | No `/OPI` external references |
| **X4-19** | §6.14 | `/Link` annotations suppressed automatically in `PdfStandard::PdfX4` |
| **X4-20** | §6.7 | Uncompressed `/Metadata` XMP stream with UTF-8 BOM `xpacket` wrapper |
| **X4-21** | §6.7.2 | Required XMP elements: `pdfxid:GTS_PDFXVersion`, `dc:title`, `xmp:CreateDate`, `xmp:ModifyDate`, `xmp:MetadataDate`, `xmpMM:DocumentID`, `xmpMM:InstanceID`, `xmpMM:VersionID`, `xmpMM:RenditionClass=default`, `pdf:Trapped=False`, plus synchronized `PdfMetadata` |
| **X4-22** | §6.7 | Synchronized `/Info` dictionary (`/Title`, `/CreationDate`, `/ModDate`, `/GTS_PDFXVersion (PDF/X-4)`, `/Trapped /False`) with zero duplicate keys |
| **X4-23** | §6.13 | Page-level `/Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>` on every page |
| **X4-24** | §6.16 | Optional Content Groups (`/OCProperties` with `/OCGs`, `/D << /BaseState /ON /Order [...] >>`, named `/Type /OCG`, and ISO 19593-1 `/GTS_Metadata << /GTS_ProcStepsGroup ... >>`) |
| **X4-25** | §6.2.6 | Valid overprint `/ExtGState` dictionaries (`/OP`, `/op`, `/OPM 0\|1`) |

---

## 4. Japanese Double Tonbo (日本式トンボ) Coordinate Specification

Let $1\text{ mm} = \frac{72}{25.4}\text{ pt} \approx 2.83464567\text{ pt}$, trim size be $W \times H$, bleed be $B$ (default $3.0\text{ mm}$ for Japanese marks), tonbo extension length $L = 9.0\text{ mm}$, and outer white margin $M_{\text{out}} = 3.0\text{ mm}$.

- **Media offset**: $\text{offset} = B + L + M_{\text{out}}$ ($15.0\text{ mm}$ when $B = 3.0\text{ mm}$).
- **Stroke**: `0.3 pt`, `LineCap::Butt`, color `Separation /All` at `100%` tint with CMYK `(1, 1, 1, 1)` alternate color space.
- **Non-intrusion invariant**: No corner or center tonbo stroke enters the open bleed interior $(-B, W + B) \times (-B, H + B)$.

### 4.1 Corner Tonbo (Top-Left $(0, 0)$ in trim-relative coordinates; other 3 corners by reflection)

When $B > 0$:
1. Horizontal inner (trim top): $(-B - L,\; 0) \to (-B,\; 0)$
2. Vertical outer (bleed left): $(-B,\; -B - L) \to (-B,\; 0)$
3. Vertical inner (trim left): $(0,\; -B - L) \to (0,\; -B)$
4. Horizontal outer (bleed top): $(-B - L,\; -B) \to (0,\; -B)$

When $B = 0$: falls back to single-line corner marks offset $3.0\text{ mm}$ outside the trim edge.

### 4.2 Center Tonbo (4 Edge Midpoints)

With $D_c = B + L / 2$, $S_{\text{long}} = \min(12.0\text{ mm},\; \max(3.0\text{ mm},\; \text{edge}/4))$, and target circle radius $R_c = 1.5\text{ mm}$:
- **Top** $(W/2,\; -D_c)$: horizontal line length $2 S_{\text{long}}$, vertical line from $-B - L$ to $-B$, circle radius $R_c$.
- **Bottom** $(W/2,\; H + D_c)$: mirrored vertically.
- **Left** $(-D_c,\; H/2)$ and **Right** $(W + D_c,\; H/2)$: rotated $90^\circ$.

---

## 5. Overprint Control & ISO 19593-1 PDF Processing Steps

### 5.1 Overprint (`/ExtGState`) Behavior

- **Automatic K100% Small-Text Overprint** (enabled by default in `PdfStandard::PdfX4` via `PrepressOptions::overprint_black_text = true`):
  - Pure K100% opaque text (`CMYK(0, 0, 0, 100%)` or `#000000` normalized to K100%) at `font_size <= 12 pt` automatically receives `/Type /ExtGState /OP false /op true /OPM 1`.
  - Rich-black text, grayscale (`K < 100%`), large headings (`> 12 pt`), and elements with `-sorane-overprint: none` knock out as normal.
- **Explicit CSS Overprint**:
  - `-sorane-overprint: fill` → `/OP false /op true /OPM 1`
  - `-sorane-overprint: stroke` → `/OP true /op false /OPM 1`
  - `-sorane-overprint: all` → `/OP true /op true /OPM 1`
- **White Overprint Suppression (GWG 2022 `PF-08`)**:
  - Overprint requested on `CMYK(0, 0, 0, 0)`, `RGB(255, 255, 255)`, or `0%` spot tint is automatically suppressed in the PDF output and reported as `PF-08` (`Error`) in preflight.
  - Opaque white ink spot plates (`spot(White, 100%, ...)` with `tint > 0`) are **not** 0%-ink white and are permitted to overprint.

### 5.2 ISO 19593-1 Processing Steps (OCG Layers)

- Each distinct `-sorane-processing-step` emits one `/Type /OCG` object containing:
  - `/Name (<Group> - <Type>)` (or `(<Group>)`)
  - `/Intent [/View /Design]`
  - `/Usage << /Print << /PrintState /OFF|/ON >> /View << /ViewState /ON >> >>` (`/PrintState /ON` for `White`, `Varnish`, `Primer`, `Braille`; `/PrintState /OFF` for non-printing `Structural`, `Dimensions`, `Legend`, `Positions`)
  - `/GTS_Metadata << /GTS_ProcStepsGroup /<Group> [/GTS_ProcStepsType /<Type>] >>`
- All processing-step objects are attached via `/OC <ocg_ref>` on non-isolated Form XObjects and registered in `/Catalog /OCProperties << /OCGs [...] /D << /Name (Default) /BaseState /ON /Order [...] /ON [...] >> >>`.
- Overlapping processing steps automatically enable overprint (`OverprintMode::Auto` → `/OP true /op true /OPM 1`) so finishing lines never knock out underlying print artwork.

---

## 6. Native CMYK Raster Images & Commercial Sheetfed Imposition

### 6.1 Native 4-Channel CMYK JPEG Passthrough & Raster Color-Space Preflight

- 4-channel Adobe CMYK / YCCK JPEGs (`SOF` `Nf = 4`) are embedded losslessly via `/Filter /DCTDecode` with `/Decode [1 0 1 0 1 0 1 0]` and normalized to `/DeviceCMYK` against the PDF/X-4 CMYK `/OutputIntents` (no RGB round-trip, zero duplicate ICC streams).
- Preflight header inspection classifies PNG (`IHDR` color type), JPEG (`SOF` component count `Nf`), and WebP into `Gray`, `Rgb`, or `Cmyk`, recording `PreflightReport::{cmyk_image_count, rgb_image_count}`:
  - Native 4-channel CMYK JPEGs and Grayscale images pass PDF/X-4 preflight with zero `PF-04` warnings.
  - RGB raster images emit a `PF-04` `Warning` in `PdfStandard::PdfX4` advising native CMYK JPEG for press-critical photography.

### 6.2 Commercial Sheetfed Imposition (`Spread` & `Booklet`)

`impose_fragment_tree(&FragmentTree, &ImpositionOptions)` transforms paginated single pages into 2-up press sheets prior to PDF serialization and preflight:

- **2-Up Reader's Spreads (`ImpositionMode::Spread`)**:
  - `BindingSide::Left` (左綴じ): `[verso | recto]` (`[p.2 | p.3]`); `BindingSide::Right` (右綴じ / Japanese vertical): `[recto | verso]` (`[p.3 | p.2]`).
  - With `first_page_alone: true` (default), page 1 (and any unpaired final cover) remains a single-page sheet; with `first_page_alone: false`, pages pair sequentially `(1, 2), (3, 4), ...` (ideal for wrap-around paperback covers with `spine_width_pt > 0`).
- **2-Up Saddle-Stitch Booklet Signatures (`ImpositionMode::Booklet`)**:
  - Automatically pads page count to a multiple of 4 (`N = ceil(pages / 4) * 4`, `S = N / 4` physical sheets).
  - For sheet `s = 0..S-1` (outermost to innermost):
    - `BindingSide::Left` (左綴じ): Front `[N - 2s | 2s + 1]`, Back `[2s + 2 | N - 1 - 2s]` (1-based).
    - `BindingSide::Right` (右綴じ): Front `[2s + 1 | N - 2s]`, Back `[N - 1 - 2s | 2s + 2]` (1-based).
- **Creep Compensation (ノド補正 / `creep_pt`)**:
  - Shifts inner booklet sheets linearly inward toward the spine by `shift_s = creep_pt * s / (S - 1)` (`+shift_s` on the left half, `-shift_s` on the right half) so outer fore-edge margins remain optically aligned after face-trimming.
- **Spine Bleed Clipping & Registration-Color Dashed Fold Marks (折りトンボ)**:
  - Left half content is clipped at `x <= slot_w` and right half content at `x >= slot_w + spine_width_pt`, preventing inner bleed crossover while preserving full 3-edge outer bleed.
  - Registration-color (`Separation /All`) dashed fold/crease marks (`[3pt, 2pt]`) are rendered strictly outside `/BleedBox` at each X coordinate in `PageFragment::fold_marks_x_pt` (`[slot_w]` or `[slot_w, slot_w + spine_width_pt]`).
- **Multi-Signature Booklets & Stepped Collation Marks (折り丁・背丁)**:
  - Setting `signature_pages: Some(N)` (`--signature-pages N`, rounded up to a multiple of 4) partitions long books into sequential saddle-stitch signatures (`0..N`, `N..2N`, ...) rather than one oversized nested stack.
  - Setting `collation_marks: true` (`--collation-marks`) prints a stepped registration-color (`Separation /All`) bar along the outer sheet spine of each signature so bindery gatherers can verify signature order at a glance.

---

## 7. Built-in Preflight Rules (GWG 2022 Sheetfed Offset & ISO 19593-1)

| Code | Check | Default Threshold | Severity |
|---|---|---|---|
| **PF-01** | Effective raster image DPI | `< 150 dpi` Error / `< 300 dpi` Warning | Error / Warning |
| **PF-02** | CMYK total ink coverage (TAC), including RGB paints converted to process inks | `> 320%` Error / `> 300%` Warning | Error / Warning |
| **PF-03** | Hairline strokes / rules | `< 0.25 pt` | Warning |
| **PF-04** | Non-neutral sRGB vector/raster objects in PDF/X-4 | Colored sRGB fill/stroke/gradient or RGB raster image (native CMYK JPEG, Grayscale, and all-CMYK linear/radial gradients pass cleanly) | Warning |
| **PF-05** | Multi-plate rich-black small text | `font_size <= 12 pt` with `>= 2` CMYK plates | Warning |
| **PF-06** | Spot colorant alternate inconsistency | Conflicting fallbacks for same spot name | Error |
| **PF-07** | Trim-touching objects lacking full bleed | Within `1 mm` of trim without reaching bleed | Warning |
| **PF-08** | White object overprint request | `CMYK(0,0,0,0)` / `RGB(255,255,255)` / `0%` spot tint with overprint (suppressed in PDF) | Error |
| **PF-09** | ISO 19593-1 processing step interaction | Non-spot color on overlapping step (`Warning`); explicit `-sorane-overprint: none` knockout (`Error`) | Error / Warning |
| **PF-10** | Visual layout debug overlay enabled in PDF/X-4 | `PrepressOptions::debug_overlay` (`--debug-layout`) active on PDF/X-4 export | Warning |
| **PF-11** | Color conversion or PDF rendering failed | Preserve any layout findings and fail a WASM certificate if PDF serialization fails | Error |

The TAC and rich-black checks use the selected output profile, rendering intent, black point compensation and neutral K policy for converted vector paints. They inspect process color values before compositing. Raster pixel coverage, stacking and overprint interactions still require verification in the final print workflow.

---

## 8. Pure Rust ICC Color Management, Visual Proofing & PDF/X-6 (ISO 15930-9:2020)

### 8.1 Pure Rust ICC RGB→CMYK Color Management Module (`IccCmykTransform`)

When `PrepressOptions::convert_rgb_to_cmyk` (`--convert-rgb-to-cmyk`) is enabled:

- **Profile Parsing (`src/pdf/cmm.rs`)**: Parses CMYK printer (`prtr`) ICC v2 (`mft1` 8-bit LUT / `mft2` 16-bit LUT) and ICC v4 (`mBA ` LUT with B-curves, 3×3 matrix, M-curves, CLUT, and A-curves) `B2A0` / `B2A1` / `B2A2` tags in pure safe Rust (`#![forbid(unsafe_code)]`), with automatic Bradford D65→D50 chromatic adaptation, XYZ/CIELAB PCS conversion, optional Adobe Black Point Compensation (`black_point_compensation`, `--no-bpc`), and all four ICC rendering intents (`Perceptual`, `RelativeColorimetric`, `Saturation`, `AbsoluteColorimetric`). Profiles lacking a `B2A*` table fall back deterministically to TAC-clamped analytic GCR.
- **Vectors, Gradients & FlateDecode Rasters**: All sRGB vector fills, strokes, linear/radial gradient stops, and 8-bit FlateDecode RGB Image XObjects are separated to `/DeviceCMYK` (using a pre-baked $17^3$ trilinear lookup grid for rasters), clearing `PF-04` sRGB warnings in PDF/X-4 and PDF/X-6 preflight.

### 8.2 Single-Plate Separation Proof, TAC Heatmap & HTML Preflight Certificate

- **Single-Plate Proofs (`SeparationPlate::{Cyan, Magenta, Yellow, Black}` / `--separation-plate`)**: Renders any single process ink channel as a deterministic monochrome `/DeviceGray` plate proof across vectors, gradients, and FlateDecode rasters.
- **TAC & Overprint Heatmap (`PrepressOptions::tac_heatmap` / `--tac-heatmap`)**: Overlays translucent warning/critical ink-density highlights (`>300%` amber, `>320%` magenta/red), green outlines on overprinting objects, and a compact legend bar onto each page for visual press proofing.
- **HTML Preflight Certificate (`preflight_report_to_html` / `--preflight-report-html`)**: Generates a deterministic, self-contained HTML5 press-readiness certificate summarizing the PDF/X standard, PASS/FAIL badge, maximum TAC %, raster color-space breakdown, and every preflight finding.

### 8.3 PDF/X-6 (ISO 15930-9:2020)

`PdfStandard::PdfX6` (`--pdf-standard pdf-x6`) extends the strict PDF/X-4 prepress pipeline to **PDF 2.0 (ISO 32000-2)**:

- Emits `%PDF-2.0` header (`PdfVersion::Pdf20`) with mandatory CMYK `prtr` ICC profile supporting up to **ICC v4.4** (`major <= 4`, rejecting `major >= 5`).
- Embeds `/OutputIntents` with `/S /GTS_PDFX`, `/DestOutputProfile`, and `/OutputConditionIdentifier`, writes `PDF/X-6` XMP metadata (`pdfxid:GTS_PDFXVersion`) + `/Info /GTS_PDFXVersion (PDF/X-6)`, and strips forbidden interactive/encryption features.
- Verified structurally by `audit_pdfx6_bytes(&[u8]) -> Vec<PreflightFinding>` (`X6-*` conformance checks).

### 8.4 WebPub Manifest `"sorane:prepress"` Propagation

`WebPubManifest::prepress` (`"sorane:prepress"` in `publication.json`, emitted from `sorane-mark` `[publication.prepress]`) accepts `bleed`, `marks`, `marks_style`, `imposition`, `binding`, `signature_pages`, `collation_marks`, `color_bars`, `page_info`, `pdf_standard`, `cmyk_profile`, `output_intent_name`, `convert_rgb_to_cmyk`, and `overprint_black_text`.

- **CSS defaults**: `WebPubPrepress::to_page_css()` strictly sanitizes `bleed` (`0` or non-negative length with `mm|cm|in|pt|pc|px|Q`, max 24 chars) and `marks` (`none | crop | cross | crop cross | cross crop`) and injects `@page { ... }` before `resource_css`, so stylesheet/chapter rules can override manifest defaults.
- **CLI / API precedence**: `WebPubPrepress::apply_defaults()` populates only unset/default fields on `PrepressOptions` and `PdfOptions`; explicit caller or CLI flags always take precedence.


