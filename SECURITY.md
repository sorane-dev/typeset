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
- **SVG & raster images**: Embedded `<svg>` rendering uses `hardened_usvg_options`, blocking local filesystem reads via `<image href="...">` and nested SVG/SVGZ data URIs while allowing bounded inline raster images (<= 8 MiB). Inline `data:` image URIs across layout are decoded through a single bounded decoder (<= 16 MiB).
- **WebPub manifests & HTML rewriting**: `render_webpub_directory_to_pdf` and `inline_local_images_in_html` enforce `canonicalize`-based directory containment, regular-file validation, HTML-comment skipping, attribute escaping, and bounded reads (32 MiB per text resource, 64 MiB cumulative local images, 2,048 chapters). Note that CLI single-file local image inlining trusts the input file's directory as the asset root.
- **No implicit host font scanning in libraries**: `FontBundle` requires explicit font bytes; `--auto-fonts` is restricted to the CLI binary boundary. `@font-face` rules enforce per-font (32 MiB), total (64 MiB), and rule-count (64) limits, pre-validate WOFF1/WOFF2 `totalSfntSize` headers prior to decompression, and validate OpenType `head`/`maxp`/`fvar`/`MATH` tables.
- **Bounded CSS, MathML, layout & PDF output**: CSS `var()` expansion guards against cyclic and exponential expansion (16 KiB budget), CSS `calc()`/`@media`/`@layer`/selectors/spot colors enforce strict recursion and backtracking budgets, MathML enforces `MAX_MATHML_DEPTH = 128` with iterative traversal, pagination enforces `MAX_PAGES` without infinite deferral loops, and PDF generation validates finite geometry/font sizes and xref offsets.
