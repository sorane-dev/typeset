# AGENTS.md — `sorane-dev/typeset`

This repository provides `sorane-typeset` (pure-Rust browser-free CSS Paged Media typesetting engine outputting deterministic PDF/A-2b/3b/4, PDF/X-4, PDF/UA-1, and EPUB 3.3).

- **Conformance Tier**: Tier 2
- **License**: `MIT OR Apache-2.0` (clean-room only; never copy code from `AGPL-3.0-only` or CLA-restricted repositories)

## Normative Hierarchy

Follow the `sorane-dev` English-canonical normative hierarchy hosted in [`sorane-dev/sorane`](https://github.com/sorane-dev/sorane):

1. **`SORANE-SEC-GL`**: https://sorane.dev/security/toc.html
2. **`SORANE-ARCH`**: https://sorane.dev/architecture/toc.html
3. **`SORANE-CODE`**: https://sorane.dev/coding-practice/toc.html

## Repository Invariants

- **Memory safety & determinism (`CODE-RUST-01`, `CODE-RUST-05`)**: Preserve `#![forbid(unsafe_code)]`, deterministic byte-for-byte PDF and EPUB generation (`BTreeMap` / explicit sorting), and explicit bounds on untrusted HTML/CSS/SVG/font inputs.
- **Standards conformance**: Keep [docs/css-typesetting-spec.md](docs/css-typesetting-spec.md) and [docs/prepress-pdfx4-spec.md](docs/prepress-pdfx4-spec.md) aligned with implemented CSS Paged Media, PDF/A+UA, PDF/X-4, and EPUB 3.3 features.
- **Synthetic fixtures only**: Never commit copyrighted fonts or non-synthetic personal documents.

## Local Verification

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```
