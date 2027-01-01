#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
set -euo pipefail

BIN="target/debug/sorane-typeset"
OUT_DIR=""
REQUIRE_EPUBCHECK=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin)
      [[ $# -ge 2 ]] || { echo "error: --bin requires a value" >&2; exit 2; }
      BIN="$2"
      shift 2
      ;;
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a value" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    --require-epubcheck)
      REQUIRE_EPUBCHECK=1
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: scripts/verify-epub-standards.sh [--bin PATH] [--out DIR] [--require-epubcheck]

Generates representative EPUB 3.3 publications across general technical books (multi-chapter
WebPub with SVG, MathML, PNG images, tables, footnotes, cover, and standalone Markdown) and
Japanese vertical writing (vertical-rl sorane-mark.toml project and vertical-lr HTML),
verifies byte-identical determinism and OCF ZIP/XML structure, and validates all outputs with
W3C EPUBCheck (when available via EPUBCHECK_JAR, EPUBCHECK_BIN, or PATH, or required).
EOF
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      exit 2
      ;;
  esac
done

if [[ ! -x "$BIN" ]]; then
  echo "error: sorane-typeset binary not executable: $BIN" >&2
  exit 1
fi

CLEANUP=0
if [[ -z "$OUT_DIR" ]]; then
  OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sorane-epub-standards.XXXXXX")"
  CLEANUP=1
else
  mkdir -p "$OUT_DIR"
fi
trap 'if [[ "$CLEANUP" -eq 1 ]]; then rm -rf "$OUT_DIR"; fi' EXIT

EPUBCHECK_CMD=()
if [[ -n "${EPUBCHECK_JAR:-}" && -f "${EPUBCHECK_JAR}" ]]; then
  EPUBCHECK_CMD=(java -jar "${EPUBCHECK_JAR}")
elif [[ -n "${EPUBCHECK_BIN:-}" && -x "${EPUBCHECK_BIN}" ]]; then
  EPUBCHECK_CMD=("${EPUBCHECK_BIN}")
elif command -v epubcheck >/dev/null 2>&1; then
  EPUBCHECK_CMD=("$(command -v epubcheck)")
fi

if [[ "$REQUIRE_EPUBCHECK" -eq 1 && "${#EPUBCHECK_CMD[@]}" -eq 0 ]]; then
  echo "error: --require-epubcheck set, but EPUBCheck was not found via EPUBCHECK_JAR, EPUBCHECK_BIN, or PATH" >&2
  exit 1
fi

# Generate fixtures via Python to keep binary PNGs and UTF-8 / IVS sequences exact.
python3 -I - "$OUT_DIR" <<'PY'
import base64, os, sys

out = sys.argv[1]
tiny_png = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=="
)

# 1. Multi-chapter Technical Book (WebPub)
tech_dir = os.path.join(out, "tech-webpub")
os.makedirs(tech_dir, exist_ok=True)
with open(os.path.join(tech_dir, "cover.png"), "wb") as f:
    f.write(tiny_png)
with open(os.path.join(tech_dir, "diagram.png"), "wb") as f:
    f.write(tiny_png)
with open(os.path.join(tech_dir, "style.css"), "w", encoding="utf-8") as f:
    f.write(
        "@page { size: A5; margin: 18mm; @top-center { content: 'Running'; } }\n"
        "@media print { .no-print { display: none; } }\n"
        ".callout { border-left: 3px solid #0969da; padding-left: 0.75em; }\n"
    )
with open(os.path.join(tech_dir, "ch1.md"), "w", encoding="utf-8") as f:
    f.write(
        "# Chapter 1: Systems Architecture\n\n"
        "See [Chapter 2](ch2.html#math-svg) for equations and vector figures[^1].\n\n"
        "## Memory Guarantees\n\n"
        "```rust\nfn sum(xs: &[u32]) -> u32 { xs.iter().sum() }\n```\n\n"
        "| Format | Direction | Determinism |\n"
        "| --- | --- | --- |\n"
        "| PDF | Paged | Byte-identical |\n"
        "| EPUB 3.3 | Reflowable | Byte-identical |\n\n"
        "![Architecture Diagram](diagram.png)\n\n"
        "[^1]: Zero-unsafe Pure Rust pipeline.\n"
    )
with open(os.path.join(tech_dir, "ch2.html"), "w", encoding="utf-8") as f:
    f.write(
        '<!doctype html><html lang="en"><head><title>Chapter 2: SVG &amp; MathML</title></head>'
        '<body><h1>Chapter 2: SVG &amp; MathML</h1>'
        '<input type="radio" id="tab" checked><label for="tab">Print edition</label>'
        '<label for="done">Progress</label><progress id="done" value="1" max="3"></progress>'
        '<output for="tab done">1</output>'
        '<h2 id="math-svg">Vector Graphics &amp; Formula</h2>'
        '<svg viewBox="0 0 120 40" width="120" height="40">'
        '<defs><linearGradient id="g1"><stop offset="0%" stop-color="#edf1f7"/></linearGradient></defs>'
        '<rect x="0" y="0" width="120" height="40" fill="url(#g1)"/></svg>'
        '<math display="block"><msup><mi>e</mi><mrow><mi>i</mi><mi>π</mi></mrow></msup>'
        '<mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>'
        '<p><img src="diagram.png" alt="Reused Diagram"></p>'
        '</body></html>\n'
    )
with open(os.path.join(tech_dir, "publication.json"), "w", encoding="utf-8") as f:
    f.write(
        '{"name":"Sorane Technical Handbook","inLanguage":"en","readingProgression":"ltr",'
        '"readingOrder":['
        '{"url":"ch1.md","name":"Chapter 1: Systems Architecture"},'
        '{"url":"ch2.html","name":"Chapter 2: SVG & MathML"}'
        '],"resources":[{"url":"style.css"}]}\n'
    )

# 2. Multi-chapter Japanese Vertical-RL Book (sorane-mark.toml)
ja_dir = os.path.join(out, "ja-vertical-project")
os.makedirs(ja_dir, exist_ok=True)
with open(os.path.join(ja_dir, "cover.png"), "wb") as f:
    f.write(tiny_png)
with open(os.path.join(ja_dir, "sorane-mark.toml"), "w", encoding="utf-8") as f:
    f.write(
        '[publication]\n'
        'title = "日本語縦書き組版ガイド"\n'
        'author = "空音太郎"\n'
        'lang = "ja"\n'
        'writing_mode = "vertical"\n'
        'allow_safe_html = true\n'
        'entries = ["ch01.md", "ch02.md"]\n'
    )
with open(os.path.join(ja_dir, "ch01.md"), "w", encoding="utf-8") as f:
    f.write(
        "# 第一章　縦組の基礎\n\n"
        "東京都葛\U000E0100飾区の<ruby>縦組<rp>（</rp><rt>たてぐみ</rt><rp>）</rp></ruby>は、"
        "<span class=\"tcy\">20</span>世紀から続く<span class=\"bouten\">美しい</span>組版である[^ja1]。\n\n"
        "[^ja1]: 縦書き書籍のポップアップ脚注テスト。\n"
    )
with open(os.path.join(ja_dir, "ch02.md"), "w", encoding="utf-8") as f:
    f.write(
        "# 第二章　技術コード例\n\n"
        "前章の[縦組の基礎](ch01.md)を踏まえたコード例を示す。\n\n"
        "```rust\nlet writing_mode = \"vertical-rl\";\n```\n"
    )

# 3. Standalone Markdown Technical Guide
with open(os.path.join(out, "standalone-tech.md"), "w", encoding="utf-8") as f:
    f.write(
        "---\n"
        "title: Standalone CLI Guide\n"
        "author: Sorane Dev\n"
        "lang: en\n"
        "---\n\n"
        "# Standalone CLI Guide\n\n"
        "Generates reflowable EPUB 3.3 without requiring font files[^note].\n\n"
        "```sh\nsorane-typeset guide.md -o guide.epub\n```\n\n"
        "[^note]: Deterministic across native and WebAssembly.\n"
    )

# 4. Vertical-LR Japanese HTML
with open(os.path.join(out, "vertical-lr.html"), "w", encoding="utf-8") as f:
    f.write(
        '<!doctype html><html lang="ja"><head><title>縦組左から右</title></head>'
        '<body><h1>見出し</h1><p>左から右へ進む縦組み（vertical-lr）の検証。</p></body></html>\n'
    )
PY

TECH_EPUB="$OUT_DIR/tech-handbook.epub"
TECH_EPUB_2="$OUT_DIR/tech-handbook-repeat.epub"
JA_VR_EPUB="$OUT_DIR/ja-vertical-rl.epub"
MD_EPUB="$OUT_DIR/standalone-tech.epub"
JA_VL_EPUB="$OUT_DIR/ja-vertical-lr.epub"

"$BIN" "$OUT_DIR/tech-webpub" \
  --highlight \
  --cover "$OUT_DIR/tech-webpub/cover.png" \
  --author "Sorane Team" \
  --publisher "Sorane Press" \
  --rights "MIT OR Apache-2.0" \
  -o "$TECH_EPUB"

"$BIN" "$OUT_DIR/tech-webpub" \
  --highlight \
  --cover "$OUT_DIR/tech-webpub/cover.png" \
  --author "Sorane Team" \
  --publisher "Sorane Press" \
  --rights "MIT OR Apache-2.0" \
  -o "$TECH_EPUB_2"

cmp -s "$TECH_EPUB" "$TECH_EPUB_2" || {
  echo "error: EPUB output is not byte-identical deterministic" >&2
  exit 1
}

"$BIN" "$OUT_DIR/ja-vertical-project" \
  --cover "$OUT_DIR/ja-vertical-project/cover.png" \
  --publisher "空音出版" \
  -o "$JA_VR_EPUB"

"$BIN" "$OUT_DIR/standalone-tech.md" --highlight -o "$MD_EPUB"

"$BIN" "$OUT_DIR/vertical-lr.html" --writing-mode vertical-lr --lang ja -o "$JA_VL_EPUB"

EPUBS=("$TECH_EPUB" "$JA_VR_EPUB" "$MD_EPUB" "$JA_VL_EPUB")

# Independent Python OCF ZIP + XML structural verification.
python3 -I - "${EPUBS[@]}" <<'PY'
import sys, zipfile, xml.etree.ElementTree as ET

for path in sys.argv[1:]:
    with zipfile.ZipFile(path, "r") as zf:
        bad = zf.testzip()
        assert bad is None, f"{path}: corrupt ZIP entry {bad}"
        names = zf.namelist()
        assert names[0] == "mimetype", f"{path}: first entry is {names[0]!r}"
        info = zf.getinfo("mimetype")
        assert info.compress_type == zipfile.ZIP_STORED, f"{path}: mimetype must be Stored"
        assert len(info.extra) == 0, f"{path}: mimetype must have empty extra field"
        assert zf.read("mimetype") == b"application/epub+zip"
        for name in names:
            if name.endswith((".xml", ".opf", ".xhtml", ".ncx")):
                ET.fromstring(zf.read(name))
    print(f"OCF ZIP + XML structural check OK: {path}")
PY

if [[ "${#EPUBCHECK_CMD[@]}" -gt 0 ]]; then
  echo "Running W3C EPUBCheck: ${EPUBCHECK_CMD[*]}"
  "${EPUBCHECK_CMD[@]}" --version
  for epub in "${EPUBS[@]}"; do
    echo "Validating $(basename "$epub")..."
    "${EPUBCHECK_CMD[@]}" --failonwarnings "$epub"
  done
  echo "All ${#EPUBS[@]} EPUB 3.3 fixtures passed W3C EPUBCheck with 0 errors and 0 warnings."
else
  echo "note: EPUBCheck not installed; skipped live W3C EPUBCheck validation (pass --require-epubcheck in CI)."
fi
