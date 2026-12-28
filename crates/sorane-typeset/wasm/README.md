# `@sorane/typeset`

Pure Rust, zero-MPL CSS Paged Media typesetting and deterministic PDF engine compiled to WebAssembly.

All fonts must be supplied explicitly as raw TTF/OTF/TTC/WOFF/WOFF2 bytes (`Uint8Array` / `ArrayBuffer`) so output is byte-identical across browsers, Node.js, and native x86_64/arm64 hosts.

## Variants

- **`full`** (default): includes embedded SVG vector rendering via `usvg` + `krilla-svg` and Pure Rust Liang English hyphenation (`hyphenation`).
- **`compact`**: built with `--no-default-features --features wasm` (omits `usvg` / `resvg` / `krilla-svg` and the built-in English hyphenation table for smaller bundles while preserving text, tables, footnotes, `vertical-rl`, raster PNG/JPEG/WebP, CMYK/spot colors, PDF/A-2b, PDF/A-4, PDF/X-4, and PDF/UA-1).

Both variants default to the non-LSTM UAX #14 segmenter (`icu_segmenter/compiled_data`) for compact bundle size; complex Southeast Asian line breaking (Thai/Lao/Khmer/Myanmar) can be enabled in Rust builds via `--features sea-line-break`.

## Usage

```js
import { createFontBundle, renderHtmlToPdf, renderWebPubToPdf } from "@sorane/typeset";

const fonts = await createFontBundle([
  { role: "regular", bytes: regularTtf },
  { role: "bold", bytes: boldTtf },
  { role: "cjk-fallback", bytes: cjkTtf },
]);

try {
  const pdf = await renderHtmlToPdf("<!doctype html><h1>Hello 組版</h1>", fonts, {
    title: "Sample",
    lang: "ja",
    variant: "full", // or "compact"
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
