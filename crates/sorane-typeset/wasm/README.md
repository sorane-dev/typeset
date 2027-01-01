# `@sorane/typeset`

Pure Rust CSS Paged Media typesetting and deterministic PDF engine compiled to WebAssembly.

Sorane Typeset is licensed under `MIT OR Apache-2.0`. Its dependencies carry their own licenses. The [locked dependency graph](https://github.com/sorane-dev/typeset/blob/main/Cargo.lock) for both variants includes MPL-2.0 packages such as `cssparser` and `dtoa-short`.

All fonts must be supplied explicitly as raw TTF/OTF/TTC/WOFF/WOFF2 bytes (`Uint8Array` / `ArrayBuffer`) so output is byte-identical across browsers, Node.js, and native x86_64/arm64 hosts.

## Variants

- **`full`** (default): includes embedded SVG vector rendering via `usvg` + `krilla-svg` and Pure Rust Liang English hyphenation (`hyphenation`).
- **`compact`**: built with `--no-default-features --features wasm` (omits `usvg` / `resvg` / `krilla-svg` and the built-in English hyphenation table for smaller bundles while preserving text, tables, footnotes, `vertical-rl`, raster PNG/JPEG/WebP, CMYK/spot colors, PDF/A-2b, PDF/A-4, PDF/X-4, and PDF/UA-1).

Both variants default to the non-LSTM UAX #14 segmenter (`icu_segmenter/compiled_data`) for compact bundle size; complex Southeast Asian line breaking (Thai/Lao/Khmer/Myanmar) can be enabled in Rust builds via `--features sea-line-break`.

## Usage

```js
import { createFontBundle, preflightHtmlToJson, renderHtmlToPdf, renderWebPubToPdf } from "@sorane/typeset";

const fonts = await createFontBundle([
  { role: "regular", bytes: regularTtf },
  { role: "bold", bytes: boldTtf },
  { role: "cjk-fallback", bytes: cjkTtf },
]);

try {
  const pdf = await renderHtmlToPdf("<!doctype html><h1>Hello 組版</h1>", fonts, {
    title: "Sample",
    lang: "ja",
    pageLayout: "two-page-right",
    prepress: { marksStyle: "japanese", colorBars: true, pageInfo: true },
    variant: "full", // or "compact"
  });
  const preflight = await preflightHtmlToJson("<!doctype html><h1>Hello 組版</h1>", fonts, {
    standard: "pdf-x4",
    cmykProfileBase64: cmykIccBase64,
  });
} finally {
  fonts.free();
}
```

### Browser (with WOFF2 fonts)

```js
import { renderHtmlToPdf } from "@sorane/typeset";

const regularWoff2 = await fetch("/fonts/inter-regular.woff2").then((r) => r.arrayBuffer());
const jpWoff2 = await fetch("/fonts/noto-sans-jp.woff2").then((r) => r.arrayBuffer());

const pdf = await renderHtmlToPdf("<!doctype html><html lang='ja'><body><p>組版</p></body></html>", [
  { role: "regular", bytes: regularWoff2 },
  { role: "cjk-fallback", bytes: jpWoff2 },
]);
```

### EPUB 3.3 (no fonts required)

```js
import { renderHtmlToEpub, renderWebPubToEpub } from "@sorane/typeset";

// Single HTML document (e.g. Japanese vertical-rl book)
const epub = await renderHtmlToEpub(
  "<!doctype html><html lang='ja'><body><h1>第一章</h1><p><ruby>縦組<rt>たてぐみ</rt></ruby></p></body></html>",
  {
    title: "縦書きサンプル",
    lang: "ja",
    author: "Sorane Team",
    writingMode: "vertical-rl",
    variant: "compact",
  },
);

// Multi-chapter WebPub technical book
const techEpub = await renderWebPubToEpub(
  {
    name: "Tech Handbook",
    inLanguage: "en",
    readingProgression: "ltr",
    readingOrder: [{ url: "ch1.html", name: "Chapter 1" }],
  },
  { "ch1.html": "<!doctype html><h1>Chapter 1</h1><pre><code>fn main() {}</code></pre>" },
);
```

### Cloudflare Workers (`wasmBytes` precompiled module)

```js
import { renderHtmlToPdf } from "@sorane/typeset";
import wasmModule from "@sorane/typeset/compact/sorane_typeset_bg.wasm";

export default {
  async fetch() {
    const pdf = await renderHtmlToPdf("<!doctype html><h1>Edge PDF</h1>", [
      { role: "regular", bytes: fontBytes },
    ], {
      variant: "compact",
      wasmBytes: wasmModule,
    });
    return new Response(pdf, { headers: { "content-type": "application/pdf" } });
  },
};
```
