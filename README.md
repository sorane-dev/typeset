# soraneTypeset

A browser-independent, deterministic, Pure Rust CSS Paged Media typesetting, PDF, and EPUB 3.3 engine (`MIT OR Apache-2.0`).

See [`crates/sorane-typeset/README.md`](crates/sorane-typeset/README.md) for the full feature matrix, Rust library usage, CLI examples (PDF & EPUB 3.3), and `@sorane/typeset` WebAssembly bindings, and [`docs/css-typesetting-spec.md`](docs/css-typesetting-spec.md) for the normative CSS Paged Media subset specification.

## Quick Commands

```sh
# Render Markdown or HTML to deterministic PDF
cargo run --locked -p sorane-typeset --features cli -- --auto-fonts --highlight --page-size A4 -o page.pdf page.md

# Publish Markdown, WebPub, or sorane-mark.toml to deterministic EPUB 3.3 (no fonts required)
cargo run --locked -p sorane-typeset --features cli -- --highlight --cover cover.png -o book.epub book/
cargo run --locked -p sorane-typeset --features cli -- --writing-mode vertical-rl --lang ja -o novel.epub novel.md

# Build @sorane/typeset (full & compact) WebAssembly bundles
crates/sorane-typeset/wasm/build.sh dist/sorane-typeset-wasm
```

## Related Repositories

- [`sorane-dev/mark`](https://github.com/sorane-dev/mark) — `sorane-mark` Markdown renderer, semantic specs, LSP, and live preview
- [`sorane-dev/xml`](https://github.com/sorane-dev/xml) — `sorane-xml` clean-room XML security auditor, CDR disarming, pure-Rust XSLT 1.0 renderer, and signature verifier

## License

Licensed under either the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
