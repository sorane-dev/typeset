# Security Policy

## Supported Versions

Security updates are applied to the latest `1.x` release on `main` (`sorane-typeset` and `@sorane/typeset`).

## Reporting a Vulnerability

Please report security vulnerabilities privately through GitHub Security Advisories for `sorane-dev/typeset`, rather than opening a public issue.

Include:
- Affected crate/package (`sorane-typeset`, `sorane-typeset` CLI, or `@sorane/typeset` Wasm)
- Minimal reproduction input (HTML/CSS/SVG/MathML/WebPub) and feature flags
- Expected vs. actual behavior

## Security Boundaries

- **Memory safety**: `#![forbid(unsafe_code)]` is enforced at both the library and CLI crate roots.
- **SVG & raster images**: Embedded `<svg>` rendering uses `parse_hardened_svg_tree` and `hardened_usvg_options`, enforcing an 8 MiB payload limit, rejecting gzip/SVGZ bombs, `<!DOCTYPE>`/`<!ENTITY>` declarations, excessive element count (> 32,768), nesting depth (> 512), `<use>` DAG expansion (> 65,536 nodes), excessive filters/blur/turbulence, local filesystem reads via `<image href="...">`, and nested SVG/SVGZ data URIs while validating raster pixel dimensions (<= 16,384 px per side, <= 64M total pixels, <= 8 MiB inline / <= 16 MiB `data:` URI).
- **EPUB 3.3 active-content & container hardening**: EPUB XHTML5 serialization strips active/executable elements (`<script>`, `<style>`, `<iframe>`, `<object>`, `<embed>`, `<form>`, SVG `<foreignObject>`/`<handler>`/SMIL animations, etc.), all `on*` event handlers, and unsafe URI schemes (`javascript:`, `vbscript:`, `data:text/html`, etc.); sanitizes SVG assets and cover images with `sanitize_svg_for_epub`; strips `@import` and unsafe/remote CSS `url(...)` values; and validates OCF ZIP entry names against traversal, case-insensitive collisions, and control/Windows-forbidden characters.
- **WebPub manifests, CSS `@import`, & HTML rewriting**: `render_webpub_directory_to_pdf`, `render_webpub_directory_to_epub`, and `inline_local_images_in_html` enforce `canonicalize`-based directory containment, regular-file validation, `.css`-extension restriction on `@import` targets, comment/raw-text-aware rewriting, attribute escaping, and bounded reads (32 MiB per text resource, 128 MiB cumulative chapters, 64 MiB cumulative local images, 2,048 chapters/resources). Note that CLI single-file local image inlining trusts the input file's directory as the asset root.
- **No implicit host font scanning & font table hardening**: `FontBundle` requires explicit font bytes; `--auto-fonts` is restricted to the CLI binary boundary. Untrusted `@font-face` faces reject `SVG `, `sbix`, and `CBDT` tables, and `build_usvg_fontdb` excludes faces with OpenType `SVG ` tables. WOFF1/WOFF2 decoding validates directory offsets/totals and enforces strict per-font (32 MiB) and cumulative (64 MiB) decompressed byte budgets (streaming zlib limit for WOFF1), TTC/OTC face counts (<= 256), and OpenType `head`/`maxp`/`fvar`/`MATH` table bounds.
- **Bounded CSS, MathML, layout, WASM & PDF output**: CSS `var()` expansion enforces both step (256) and byte (16 KiB) budgets and blocks author smuggling of internal `--sorane-*` properties; CSS `calc()`/`min()`/`max()`/`@media`/`@layer`/selectors/spot colors/counter-styles enforce strict recursion and step budgets; MathML enforces `MAX_MATHML_DEPTH = 128` across parsing and layout; pagination enforces `MAX_PAGES`, bounded table grids/dashed borders/balancing/Knuth-Plass active sets, and finite geometry; PDF generation validates finite coordinates, CMYK ICC headers, attachment filenames/budgets, and strict xref/hex-string-aware PDF/X-4 patching; and the `@sorane/typeset` JS loader isolates `initTypeset` module/WASM URLs from render options and tracks `FontBundleHandle` liveness via a private `WeakMap`.
