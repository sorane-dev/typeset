#!/usr/bin/env bash
set -euo pipefail

BIN="target/debug/sorane-typeset"
OUT_DIR=""
REQUIRE_VERAPDF=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin)
      BIN="$2"
      shift 2
      ;;
    --out)
      OUT_DIR="$2"
      shift 2
      ;;
    --require-verapdf)
      REQUIRE_VERAPDF=1
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: scripts/verify-pdf-standards.sh [--bin PATH] [--out DIR] [--require-verapdf]

Generates representative PDFs across pdf-a2b, pdf-a4, pdf-ua1, pdf-a2b-ua1, and pdf-x4,
validates PDF/A and PDF/UA outputs with veraPDF (when available or required), and runs an
ISO 15930-7 structural audit on PDF/X-4 outputs.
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
  OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sorane-pdf-standards.XXXXXX")"
  CLEANUP=1
else
  mkdir -p "$OUT_DIR"
fi
trap 'if [[ "$CLEANUP" -eq 1 ]]; then rm -rf "$OUT_DIR"; fi' EXIT

VERAPDF="${VERAPDF_BIN:-}"
if [[ -z "$VERAPDF" ]]; then
  if command -v verapdf >/dev/null 2>&1; then
    VERAPDF="$(command -v verapdf)"
  fi
fi
if [[ "$REQUIRE_VERAPDF" -eq 1 && ( -z "$VERAPDF" || ! -x "$VERAPDF" ) ]]; then
  echo "error: --require-verapdf set, but veraPDF was not found on PATH or VERAPDF_BIN" >&2
  exit 1
fi

FONT_REG="/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
FONT_BOLD="/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"
FONT_MONO="/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
FONT_CJK="/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf"

for f in "$FONT_REG" "$FONT_BOLD" "$FONT_MONO" "$FONT_CJK"; do
  if [[ ! -f "$f" ]]; then
    echo "error: required deterministic test font missing: $f" >&2
    exit 1
  fi
done

FONT_ARGS=(
  --font-regular "$FONT_REG"
  --font-bold "$FONT_BOLD"
  --font-mono "$FONT_MONO"
  --font-cjk "$FONT_CJK"
)

# Locate an existing CMYK ICC profile or generate a deterministic minimal ICC v2.1 CMYK profile.
ICC_PATH="$OUT_DIR/cmyk.icc"
python3 - "$ICC_PATH" <<'PY'
import glob, struct, sys

out_path = sys.argv[1]
chosen = None
for pattern in ("/usr/share/color/icc/**/*.icc", "/usr/share/color/icc/**/*.icm"):
    for path in sorted(glob.glob(pattern, recursive=True)):
        try:
            with open(path, "rb") as fh:
                hdr = fh.read(40)
            if len(hdr) >= 40 and hdr[16:20] == b"CMYK" and hdr[36:40] == b"acsp":
                chosen = path
                break
        except OSError:
            continue
    if chosen:
        break

if chosen:
    with open(chosen, "rb") as src, open(out_path, "wb") as dst:
        dst.write(src.read())
    print(f"Using system CMYK ICC profile: {chosen}")
else:
    icc = bytearray(128)
    icc[0:4] = struct.pack(">I", 128)
    icc[8] = 2
    icc[9] = 0x10
    icc[12:16] = b"prtr"
    icc[16:20] = b"CMYK"
    icc[20:24] = b"XYZ "
    icc[36:40] = b"acsp"
    with open(out_path, "wb") as dst:
        dst.write(icc)
    print("Generated deterministic minimal CMYK ICC v2.1 profile")
PY

# 1x1 blue PNG data URI (deterministic, valid PNG).
PNG_DATA_URI="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=="
SVG_DATA_URI="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI4MCIgaGVpZ2h0PSIyOCI+PHJlY3Qgd2lkdGg9IjgwIiBoZWlnaHQ9IjI4IiBmaWxsPSIjMmI2Y2IwIi8+PC9zdmc+"

cat > "$OUT_DIR/horizontal-rich.html" <<HTML
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 16mm; @bottom-center { content: counter(page); font-size: 8pt; } }
  blockquote { border-left: 3pt solid #2b6cb0; padding-left: 8pt; margin: 8pt 0; }
  .fn { float: footnote; }
  table { border-collapse: collapse; width: 100%; margin: 8pt 0; }
  th, td { border: 0.5pt solid #889; padding: 3pt 5pt; }
</style>
</head>
<body>
  <h1 id="top">Standards Audit Book</h1>
  <nav role="doc-toc"><ul><li><a href="#sec-a">Section A</a></li></ul></nav>
  <h3>Skipped Heading Level Test</h3>
  <p>External reference: <a href="https://example.com">Example Site</a>.<span class="fn">Audited footnote text.</span></p>
  <blockquote><p>Blockquote with decorative accent bar.</p></blockquote>
  <h2 id="sec-a">Section A</h2>
  <ul><li>Alpha item</li><li>Beta item</li></ul>
  <table>
    <thead><tr><th scope="col">Name</th><th scope="col">Value</th></tr></thead>
    <tbody>
      <tr><td>Width</td><td>148mm</td></tr>
      <tr><td>Empty</td><td></td></tr>
    </tbody>
  </table>
  <figure><img src="${SVG_DATA_URI}" alt="Sample vector diagram"></figure>
  <figure><img src="${PNG_DATA_URI}" alt="Sample raster pixel" style="width:24pt;height:24pt;"></figure>
  <math display="block">
    <mi>x</mi><mo>=</mo><mfrac><mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow><mn>2</mn></mfrac>
  </math>
</body>
</html>
HTML

cat > "$OUT_DIR/vertical-ja.html" <<'HTML'
<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 16mm; }
  html { writing-mode: vertical-rl; }
  .tcy { text-combine-upright: all; }
  .em { text-emphasis: filled dot; }
</style>
</head>
<body>
  <h1>縦書き規格検証</h1>
  <p><ruby>日本語<rt>にほんご</rt></ruby>の<span class="em">縦書き</span>を令和<span class="tcy">8</span>年に検証する。</p>
  <p>異体字保持: 葛&#xE0100;飾区・渡邉&#xE0100;。</p>
</body>
</html>
HTML

cat > "$OUT_DIR/prepress-cmyk.html" <<'HTML'
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; }
  h1 { color: device-cmyk(0.85, 0.25, 0.0, 0.1); }
  p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
</style>
</head>
<body>
  <h1>PDF/X-4 Proof (No Bleed)</h1>
  <p>Verifies TrimBox, OutputIntents, XMP pdfxid, and trailer ID.</p>
</body>
</html>
HTML

cat > "$OUT_DIR/prepress-cmyk-bleed.html" <<'HTML'
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @page { size: A5; margin: 15mm; bleed: 3mm; marks: crop cross; }
  h1 { color: device-cmyk(0.85, 0.25, 0.0, 0.1); }
  p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
</style>
</head>
<body>
  <h1>PDF/X-4 Proof (Bleed &amp; Marks)</h1>
  <p>Verifies TrimBox, BleedBox, crop/registration marks, and CMYK OutputIntent.</p>
</body>
</html>
HTML

render_pdf() {
  local html="$1"
  local std="$2"
  local title="$3"
  local lang="$4"
  local out="$5"
  shift 5
  "$BIN" "${FONT_ARGS[@]}" --title "$title" --lang "$lang" --pdf-standard "$std" "$@" -o "$out" "$html"
}

run_verapdf() {
  local flavour="$1"
  local pdf="$2"
  if [[ -z "$VERAPDF" || ! -x "$VERAPDF" ]]; then
    echo "SKIP veraPDF ($flavour): $(basename "$pdf") (veraPDF not installed)"
    return 0
  fi
  local report="$OUT_DIR/$(basename "$pdf").verapdf-${flavour}.xml"
  set +e
  "$VERAPDF" --format mrr -f "$flavour" "$pdf" > "$report"
  local rc=$?
  set -e
  python3 - "$report" "$flavour" "$pdf" "$rc" <<'PY'
import sys, xml.etree.ElementTree as ET

report_path, flavour, pdf_path, rc = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
try:
    tree = ET.parse(report_path)
    root = tree.getroot()
except Exception as exc:
    print(f"FAIL veraPDF ({flavour}) {pdf_path}: unreadable report ({exc}), exit={rc}", file=sys.stderr)
    sys.exit(1)

vr = root.find(".//validationReport")
if vr is None:
    print(f"FAIL veraPDF ({flavour}) {pdf_path}: missing <validationReport>, exit={rc}", file=sys.stderr)
    sys.exit(1)

compliant = vr.attrib.get("isCompliant") == "true"
failed_rules = []
for rule in vr.findall(".//rule[@status='failed']"):
    clause = rule.attrib.get("clause", "?")
    test_no = rule.attrib.get("testNumber", "?")
    spec = rule.attrib.get("specification", "?")
    desc = (rule.findtext("description") or "").strip().replace("\n", " ")
    cnt = rule.attrib.get("failedChecks", "?")
    failed_rules.append(f"  - [{spec} §{clause}.{test_no}] ({cnt} checks): {desc}")

if compliant and not failed_rules:
    print(f"PASS veraPDF ({flavour}): {pdf_path}")
    sys.exit(0)

print(f"FAIL veraPDF ({flavour}): {pdf_path} (isCompliant={vr.attrib.get('isCompliant')}, exit={rc})", file=sys.stderr)
for line in failed_rules[:30]:
    print(line, file=sys.stderr)
if len(failed_rules) > 30:
    print(f"  ... ({len(failed_rules) - 30} more failed rules)", file=sys.stderr)
sys.exit(1)
PY
}

FAILURES=0

for doc in horizontal-rich vertical-ja; do
  lang="en"
  title="Standards Audit Book"
  if [[ "$doc" == "vertical-ja" ]]; then
    lang="ja"
    title="縦書き規格検証"
  fi
  for std in pdf-a2b pdf-a4 pdf-ua1 pdf-a2b-ua1; do
    out_pdf="$OUT_DIR/${doc}.${std}.pdf"
    render_pdf "$OUT_DIR/${doc}.html" "$std" "$title" "$lang" "$out_pdf"
    case "$std" in
      pdf-a2b)
        run_verapdf 2b "$out_pdf" || FAILURES=$((FAILURES + 1))
        ;;
      pdf-a4)
        run_verapdf 4 "$out_pdf" || FAILURES=$((FAILURES + 1))
        ;;
      pdf-ua1)
        run_verapdf ua1 "$out_pdf" || FAILURES=$((FAILURES + 1))
        ;;
      pdf-a2b-ua1)
        run_verapdf 2b "$out_pdf" || FAILURES=$((FAILURES + 1))
        run_verapdf ua1 "$out_pdf" || FAILURES=$((FAILURES + 1))
        ;;
    esac
  done
done

for doc in prepress-cmyk prepress-cmyk-bleed; do
  out_pdf="$OUT_DIR/${doc}.pdf-x4.pdf"
  render_pdf "$OUT_DIR/${doc}.html" pdf-x4 "Prepress Proof" en "$out_pdf" \
    --cmyk-profile "$ICC_PATH" --output-intent-name "Japan Color 2001 Coated"
  python3 - "$out_pdf" <<'PY' || FAILURES=$((FAILURES + 1))
import re, sys

path = sys.argv[1]
data = open(path, "rb").read()
errors = []

if not data.startswith(b"%PDF-1.6"):
    errors.append(f"expected %PDF-1.6 header, got {data[:16]!r}")

def parse_xref_offsets(pdf: bytes):
    # Walk classic ASCII xref chain from last startxref.
    offsets = {}
    m = list(re.finditer(rb"startxref\s+(\d+)", pdf))
    if not m:
        return offsets, b""
    pos = int(m[-1].group(1))
    latest_trailer = b""
    visited = set()
    while pos not in visited and pos < len(pdf):
        visited.add(pos)
        tail = pdf[pos:]
        if not tail.startswith(b"xref"):
            break
        tr_idx = tail.find(b"trailer")
        if tr_idx < 0:
            break
        xref_text = tail[:tr_idx].decode("latin1")
        lines = [ln.strip() for ln in xref_text.splitlines() if ln.strip()][1:]
        i = 0
        while i < len(lines):
            parts = lines[i].split()
            if len(parts) == 2 and parts[0].isdigit() and parts[1].isdigit():
                first, count = int(parts[0]), int(parts[1])
                i += 1
                for k in range(count):
                    if i < len(lines):
                        ep = lines[i].split()
                        if len(ep) >= 3 and ep[2] == "n":
                            offsets.setdefault(first + k, int(ep[0]))
                        i += 1
            else:
                i += 1
        t_open = tail.find(b"<<", tr_idx)
        t_close = tail.find(b">>", t_open)
        tr_dict = tail[t_open + 2:t_close] if t_open >= 0 and t_close > t_open else b""
        if not latest_trailer:
            latest_trailer = tr_dict
        pm = re.search(rb"/Prev\s+(\d+)", tr_dict)
        if pm:
            pos = int(pm.group(1))
        else:
            break
    return offsets, latest_trailer

def read_obj_body(pdf: bytes, offsets: dict, obj_num: int) -> bytes:
    off = offsets.get(obj_num)
    if off is None:
        return b""
    end = pdf.find(b"endobj", off)
    if end < 0:
        return b""
    return pdf[off:end]

def top_level_keys(dict_body: bytes):
    keys = []
    i = 0
    n = len(dict_body)
    def skip_str(idx):
        idx += 1
        depth = 1
        esc = False
        while idx < n and depth > 0:
            b = dict_body[idx]
            if esc:
                esc = False
            elif b == ord("\\"):
                esc = True
            elif b == ord("("):
                depth += 1
            elif b == ord(")"):
                depth -= 1
            idx += 1
        return idx
    def skip_val(idx):
        while idx < n and dict_body[idx] in b" \t\r\n":
            idx += 1
        if idx >= n:
            return idx
        c = dict_body[idx]
        if c == ord("("):
            return skip_str(idx)
        if c == ord("<") and idx + 1 < n and dict_body[idx + 1] == ord("<"):
            idx += 2
            depth = 1
            while idx < n and depth > 0:
                if dict_body[idx] == ord("("):
                    idx = skip_str(idx)
                elif dict_body[idx:idx+2] == b"<<":
                    depth += 1; idx += 2
                elif dict_body[idx:idx+2] == b">>":
                    depth -= 1; idx += 2
                else:
                    idx += 1
            return idx
        if c == ord("<"):
            j = dict_body.find(b">", idx + 1)
            return j + 1 if j >= 0 else n
        if c == ord("["):
            idx += 1
            depth = 1
            while idx < n and depth > 0:
                if dict_body[idx] == ord("("):
                    idx = skip_str(idx)
                elif dict_body[idx] == ord("["):
                    depth += 1; idx += 1
                elif dict_body[idx] == ord("]"):
                    depth -= 1; idx += 1
                else:
                    idx += 1
            return idx
        if c == ord("/"):
            idx += 1
            while idx < n and dict_body[idx] not in b" \t\r\n()<>[]{}/%":
                idx += 1
            return idx
        s = idx
        while idx < n and dict_body[idx] not in b" \t\r\n()<>[]{}/%":
            idx += 1
        if dict_body[s:idx].isdigit():
            mref = re.match(rb"\s+\d+\s+R(?=$|[\s()<>[\]{}/%])", dict_body[idx:])
            if mref:
                return idx + mref.end()
        return idx
    while i < n:
        while i < n and dict_body[i] in b" \t\r\n":
            i += 1
        if i >= n:
            break
        if dict_body[i] != ord("/"):
            i = skip_val(i)
            continue
        ks = i
        i += 1
        while i < n and dict_body[i] not in b" \t\r\n()<>[]{}/%":
            i += 1
        keys.append(dict_body[ks:i].decode("latin1"))
        i = skip_val(i)
    return keys

def extract_dict_body(obj_bytes: bytes) -> bytes:
    start = obj_bytes.find(b"<<")
    if start < 0:
        return b""
    i = start + 2
    depth = 1
    n = len(obj_bytes)
    while i < n and depth > 0:
        if obj_bytes[i] == ord("("):
            i += 1
            sd = 1
            esc = False
            while i < n and sd > 0:
                b = obj_bytes[i]
                if esc:
                    esc = False
                elif b == ord("\\"):
                    esc = True
                elif b == ord("("):
                    sd += 1
                elif b == ord(")"):
                    sd -= 1
                i += 1
        elif obj_bytes[i:i+2] == b"<<":
            depth += 1; i += 2
        elif obj_bytes[i:i+2] == b">>":
            depth -= 1
            if depth == 0:
                return obj_bytes[start+2:i]
            i += 2
        else:
            i += 1
    return b""

offsets, trailer = parse_xref_offsets(data)
if not offsets:
    errors.append("failed to parse xref offsets")
pdf_str_re = rb"(?:<[0-9A-Fa-f]+>|\((?:\\.|[^\\)])+\))"
if not re.search(rb"/ID\s*\[\s*" + pdf_str_re + rb"\s*" + pdf_str_re + rb"\s*\]", trailer):
    errors.append("missing trailer /ID array")

root_m = re.search(rb"/Root\s+(\d+)\s+0\s+R", trailer)
info_m = re.search(rb"/Info\s+(\d+)\s+0\s+R", trailer)
if not root_m:
    errors.append("missing /Root in trailer")
else:
    cat_body = extract_dict_body(read_obj_body(data, offsets, int(root_m.group(1))))
    cat_keys = top_level_keys(cat_body)
    dups = sorted({k for k in cat_keys if cat_keys.count(k) > 1})
    if dups:
        errors.append(f"duplicate /Catalog keys: {dups}")
    if b"/OutputIntents" not in cat_body:
        errors.append("missing /OutputIntents in /Catalog")
    oi_m = re.search(rb"/OutputIntents\s*\[\s*(\d+)\s+0\s+R", cat_body)
    if not oi_m:
        errors.append("malformed /OutputIntents reference")
    else:
        oi_body = read_obj_body(data, offsets, int(oi_m.group(1)))
        if b"/S /GTS_PDFX" not in oi_body:
            errors.append("OutputIntent missing /S /GTS_PDFX")
        icc_m = re.search(rb"/DestOutputProfile\s+(\d+)\s+0\s+R", oi_body)
        if not icc_m:
            errors.append("OutputIntent missing /DestOutputProfile")
        else:
            icc_obj = read_obj_body(data, offsets, int(icc_m.group(1)))
            if b"/N 4" not in icc_obj:
                errors.append("/DestOutputProfile missing /N 4")
    meta_m = re.search(rb"/Metadata\s+(\d+)\s+0\s+R", cat_body)
    if not meta_m:
        errors.append("missing /Metadata in /Catalog")
    else:
        meta_obj = read_obj_body(data, offsets, int(meta_m.group(1)))
        st = meta_obj.find(b"stream\n")
        en = meta_obj.find(b"\nendstream")
        xmp = meta_obj[st + 7:en].decode("utf-8", errors="replace") if st >= 0 and en > st else ""
        for needle in (
            "<pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>",
            "<pdf:Trapped>False</pdf:Trapped>",
            "<xmpMM:DocumentID>uuid:",
            "<xmpMM:InstanceID>uuid:",
        ):
            if needle not in xmp:
                errors.append(f"XMP missing {needle}")

if not info_m:
    errors.append("missing /Info in trailer")
else:
    info_body = extract_dict_body(read_obj_body(data, offsets, int(info_m.group(1))))
    info_keys = top_level_keys(info_body)
    dups = sorted({k for k in info_keys if info_keys.count(k) > 1})
    if dups:
        errors.append(f"duplicate /Info keys: {dups}")
    for req in (b"/GTS_PDFXVersion (PDF/X-4)", b"/Trapped /False", b"/ModDate ("):
        if req not in info_body:
            errors.append(f"/Info missing {req.decode('latin1')}")

page_count = 0
for obj_num, off in sorted(offsets.items()):
    body = read_obj_body(data, offsets, obj_num)
    if re.search(rb"/Type\s*/Page(?![A-Za-z])", body):
        page_count += 1
        if b"/TrimBox" not in body:
            errors.append(f"page object {obj_num} missing /TrimBox")
if page_count == 0:
    errors.append("no /Type /Page objects found")

if errors:
    print(f"FAIL PDF/X-4 audit: {path}", file=sys.stderr)
    for err in errors:
        print(f"  - {err}", file=sys.stderr)
    sys.exit(1)

print(f"PASS PDF/X-4 structural audit ({page_count} page(s)): {path}")
PY
done

if [[ "$FAILURES" -ne 0 ]]; then
  echo "PDF standards verification failed ($FAILURES failure(s))." >&2
  exit 1
fi
echo "All PDF standards checks passed."
