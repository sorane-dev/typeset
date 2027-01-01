// SPDX-License-Identifier: MIT OR Apache-2.0

//! v1.1 quality-hardening audit suite:
//! 1. Offline Pure-Rust structural PDF standards audit across `PdfA2b`, `PdfA4`, `PdfX4`
//!    (with and without bleed/marks), `PdfUa1`, and `PdfA2bUa1` on rich HTML (raster PNG,
//!    inline SVG, MathML, skipped heading levels `h1 -> h3`, blockquote accent bar, links,
//!    tables with empty cells, lists, and vertical Japanese).
//! 2. Seven-archetype visual and geometric corpus audit verifying convergence, zero `.notdef`
//!    glyphs, zero margin overflows, zero text/SVG overlaps, and byte-identical `hayro`
//!    rasterization.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_mark::{
    FootnoteMode, HeadingIds, RenderOptions, StandaloneOptions, WritingMode, render_standalone,
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, FragmentTree, SemanticTag},
    pdf::{PdfOptions, PdfStandard},
    render_html_to_pdf,
};

const PNG_1X1_BLUE_DATA_URI: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg==";
const SVG_SAMPLE_DATA_URI: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI4MCIgaGVpZ2h0PSIyOCI+PHJlY3Qgd2lkdGg9IjgwIiBoZWlnaHQ9IjI4IiBmaWxsPSIjMmI2Y2IwIi8+PC9zdmc+";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repo root")
}

fn load_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    for (role, path) in [
        (
            FontRole::Regular,
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ),
        (
            FontRole::Bold,
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ),
        (
            FontRole::Italic,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
        ),
        (
            FontRole::BoldItalic,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
        ),
        (
            FontRole::Mono,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ),
        (
            FontRole::CjkFallback,
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        ),
    ] {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("read font {path}: {e}"));
        bundle
            .add_font(role, bytes, 0)
            .unwrap_or_else(|e| panic!("load font {path}: {e}"));
    }
    bundle
}

fn build_minimal_cmyk_icc_profile() -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = 2;
    icc[9] = 0x10;
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn rasterize_page(pdf_bytes: &[u8], page_idx: usize, scale: f32) -> Vec<u8> {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("valid PDF for hayro");
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    let page = pdf
        .pages()
        .get(page_idx)
        .unwrap_or_else(|| panic!("missing PDF page {page_idx}"));
    render(page, &cache, &interp, &settings, &ps)
        .into_png()
        .expect("encode rasterized PNG")
}

fn count_non_white_pixels(pdf_bytes: &[u8], page_idx: usize) -> usize {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("valid PDF for hayro");
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: 1.0,
        y_scale: 1.0,
        bg_color: WHITE,
    };
    let pix = render(&pdf.pages()[page_idx], &cache, &interp, &settings, &ps);
    pix.data()
        .iter()
        .filter(|px| px.r < 250 || px.g < 250 || px.b < 250)
        .count()
}

fn parse_classic_xref_chain(pdf: &[u8]) -> (BTreeMap<usize, usize>, Vec<u8>) {
    let Some(last_sx) = pdf
        .windows(b"startxref".len())
        .rposition(|w| w == b"startxref")
    else {
        return (BTreeMap::new(), Vec::new());
    };
    let mut pos = {
        let rest = &pdf[last_sx + b"startxref".len()..];
        let s = rest.iter().position(|b| b.is_ascii_digit()).unwrap_or(0);
        let digits = &rest[s..];
        let e = digits
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(digits.len());
        std::str::from_utf8(&digits[..e])
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    };
    let mut offsets = BTreeMap::new();
    let mut latest_trailer = Vec::new();
    let mut visited = Vec::new();
    while pos < pdf.len() && !visited.contains(&pos) {
        visited.push(pos);
        let tail = &pdf[pos..];
        if !tail.starts_with(b"xref") {
            break;
        }
        let Some(tr_rel) = tail.windows(b"trailer".len()).position(|w| w == b"trailer") else {
            break;
        };
        let xref_text = String::from_utf8_lossy(&tail[..tr_rel]);
        let lines: Vec<&str> = xref_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .skip(1)
            .collect();
        let mut i = 0;
        while i < lines.len() {
            let parts: Vec<&str> = lines[i].split_ascii_whitespace().collect();
            if parts.len() == 2
                && let (Ok(first), Ok(count)) =
                    (parts[0].parse::<usize>(), parts[1].parse::<usize>())
            {
                i += 1;
                for k in 0..count {
                    if i < lines.len() {
                        let ep: Vec<&str> = lines[i].split_ascii_whitespace().collect();
                        if ep.len() >= 3
                            && ep[2] == "n"
                            && let Ok(off) = ep[0].parse::<usize>()
                        {
                            offsets.entry(first + k).or_insert(off);
                        }
                        i += 1;
                    }
                }
            } else {
                i += 1;
            }
        }
        let Some(t_open_rel) = tail[tr_rel..].windows(2).position(|w| w == b"<<") else {
            break;
        };
        let t_body = extract_dict_body(&tail[tr_rel + t_open_rel..]);
        if latest_trailer.is_empty() {
            latest_trailer = t_body.clone();
        }
        if let Some(prev) = parse_usize_after(&t_body, b"/Prev") {
            pos = prev;
        } else {
            break;
        }
    }
    (offsets, latest_trailer)
}

fn parse_usize_after(slice: &[u8], key: &[u8]) -> Option<usize> {
    let p = slice.windows(key.len()).position(|w| w == key)? + key.len();
    let rest = &slice[p..];
    let s = rest.iter().position(|b| !b.is_ascii_whitespace())?;
    let digits = &rest[s..];
    let e = digits
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    std::str::from_utf8(&digits[..e]).ok()?.parse().ok()
}

fn skip_ws(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_lit_str(data: &[u8], mut i: usize) -> usize {
    if i >= data.len() || data[i] != b'(' {
        return i;
    }
    i += 1;
    let mut depth = 1usize;
    let mut esc = false;
    while i < data.len() && depth > 0 {
        let b = data[i];
        if esc {
            esc = false;
        } else if b == b'\\' {
            esc = true;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
        }
        i += 1;
    }
    i
}

fn is_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn skip_val(data: &[u8], mut i: usize) -> usize {
    i = skip_ws(data, i);
    if i >= data.len() {
        return i;
    }
    match data[i] {
        b'(' => skip_lit_str(data, i),
        b'<' if i + 1 < data.len() && data[i + 1] == b'<' => {
            i += 2;
            let mut d = 1usize;
            while i < data.len() && d > 0 {
                if data[i] == b'(' {
                    i = skip_lit_str(data, i);
                } else if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
                    d += 1;
                    i += 2;
                } else if i + 1 < data.len() && data[i] == b'>' && data[i + 1] == b'>' {
                    d -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            i
        }
        b'<' => {
            i += 1;
            while i < data.len() && data[i] != b'>' {
                i += 1;
            }
            (i + 1).min(data.len())
        }
        b'[' => {
            i += 1;
            let mut d = 1usize;
            while i < data.len() && d > 0 {
                match data[i] {
                    b'(' => i = skip_lit_str(data, i),
                    b'[' => {
                        d += 1;
                        i += 1;
                    }
                    b']' => {
                        d -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            i
        }
        b'/' => {
            i += 1;
            while i < data.len() && !is_delim_or_ws(data[i]) {
                i += 1;
            }
            i
        }
        _ => {
            let start = i;
            while i < data.len() && !is_delim_or_ws(data[i]) {
                i += 1;
            }
            if i > start && data[start..i].iter().all(|b| b.is_ascii_digit()) {
                let gs = skip_ws(data, i);
                let mut ge = gs;
                while ge < data.len() && data[ge].is_ascii_digit() {
                    ge += 1;
                }
                if ge > gs {
                    let rs = skip_ws(data, ge);
                    if rs < data.len() && data[rs] == b'R' {
                        return rs + 1;
                    }
                }
            }
            i
        }
    }
}

fn extract_dict_body(obj_bytes: &[u8]) -> Vec<u8> {
    let Some(open) = obj_bytes.windows(2).position(|w| w == b"<<") else {
        return Vec::new();
    };
    let mut i = open + 2;
    let mut depth = 1usize;
    while i < obj_bytes.len() && depth > 0 {
        if obj_bytes[i] == b'(' {
            i = skip_lit_str(obj_bytes, i);
        } else if i + 1 < obj_bytes.len() && obj_bytes[i] == b'<' && obj_bytes[i + 1] == b'<' {
            depth += 1;
            i += 2;
        } else if i + 1 < obj_bytes.len() && obj_bytes[i] == b'>' && obj_bytes[i + 1] == b'>' {
            depth -= 1;
            if depth == 0 {
                return obj_bytes[open + 2..i].to_vec();
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    Vec::new()
}

fn top_level_dict_keys(dict_body: &[u8]) -> Vec<String> {
    let mut keys = Vec::new();
    let mut i = 0usize;
    while i < dict_body.len() {
        i = skip_ws(dict_body, i);
        if i >= dict_body.len() {
            break;
        }
        if dict_body[i] != b'/' {
            let next = skip_val(dict_body, i);
            i = if next > i { next } else { i + 1 };
            continue;
        }
        let ks = i;
        let ke = skip_val(dict_body, ks);
        keys.push(String::from_utf8_lossy(&dict_body[ks..ke]).into_owned());
        i = skip_val(dict_body, ke);
    }
    keys
}

fn read_obj<'a>(pdf: &'a [u8], offsets: &BTreeMap<usize, usize>, obj_num: usize) -> &'a [u8] {
    let Some(&off) = offsets.get(&obj_num) else {
        return &[];
    };
    let tail = &pdf[off..];
    let Some(end) = tail.windows(b"endobj".len()).position(|w| w == b"endobj") else {
        return &[];
    };
    &tail[..end]
}

fn assert_no_duplicate_keys(label: &str, dict_body: &[u8]) {
    let keys = top_level_dict_keys(dict_body);
    let mut seen = BTreeMap::<String, usize>::new();
    for k in keys {
        *seen.entry(k).or_insert(0) += 1;
    }
    let dups: Vec<_> = seen.into_iter().filter(|&(_, c)| c > 1).collect();
    assert!(
        dups.is_empty(),
        "{label}: duplicate dictionary keys: {dups:?}"
    );
}

fn assert_pdfx4_invariants(label: &str, pdf: &[u8]) {
    assert!(pdf.starts_with(b"%PDF-1.6"), "{label}: expected %PDF-1.6");
    let (offsets, trailer) = parse_classic_xref_chain(pdf);
    assert!(!offsets.is_empty(), "{label}: missing classic xref table");
    assert!(
        contains_bytes(&trailer, b"/ID"),
        "{label}: missing trailer /ID"
    );

    let root_obj = parse_usize_after(&trailer, b"/Root").expect("root obj");
    let info_obj = parse_usize_after(&trailer, b"/Info").expect("info obj");

    let cat_body = extract_dict_body(read_obj(pdf, &offsets, root_obj));
    assert_no_duplicate_keys(&format!("{label} /Catalog"), &cat_body);
    assert!(
        contains_bytes(&cat_body, b"/OutputIntents"),
        "{label}: /Catalog missing /OutputIntents"
    );
    assert!(
        contains_bytes(&cat_body, b"/Metadata"),
        "{label}: /Catalog missing /Metadata"
    );
    let meta_obj = parse_usize_after(&cat_body, b"/Metadata").expect("metadata obj");
    let meta_raw = read_obj(pdf, &offsets, meta_obj);
    let meta_text = String::from_utf8_lossy(meta_raw);
    for needle in [
        "<pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>",
        "<pdf:Trapped>False</pdf:Trapped>",
        "<xmpMM:DocumentID>uuid:",
        "<xmpMM:InstanceID>uuid:",
    ] {
        assert!(meta_text.contains(needle), "{label}: XMP missing {needle}");
    }

    let info_body = extract_dict_body(read_obj(pdf, &offsets, info_obj));
    assert_no_duplicate_keys(&format!("{label} /Info"), &info_body);
    for req in [
        b"/GTS_PDFXVersion (PDF/X-4)".as_slice(),
        b"/Trapped /False".as_slice(),
        b"/ModDate (".as_slice(),
    ] {
        assert!(
            contains_bytes(&info_body, req),
            "{label}: /Info missing {}",
            String::from_utf8_lossy(req)
        );
    }

    assert!(
        contains_bytes(pdf, b"/S /GTS_PDFX"),
        "{label}: missing /S /GTS_PDFX"
    );
    assert!(
        contains_bytes(pdf, b"/DestOutputProfile"),
        "{label}: missing /DestOutputProfile"
    );

    let is_pdf_page_obj = |obj: &[u8]| -> bool {
        let mut i = 0usize;
        while let Some(rel) = obj[i..].windows(5).position(|w| w == b"/Type") {
            let p = skip_ws(obj, i + rel + 5);
            if obj.get(p..p + 5) == Some(b"/Page") {
                let next = obj.get(p + 5).copied().unwrap_or(b' ');
                if !next.is_ascii_alphabetic() {
                    return true;
                }
            }
            i += rel + 5;
        }
        false
    };
    let mut page_count = 0usize;
    for &obj_num in offsets.keys() {
        let obj = read_obj(pdf, &offsets, obj_num);
        if is_pdf_page_obj(obj) {
            page_count += 1;
            assert!(
                contains_bytes(obj, b"/TrimBox"),
                "{label}: page obj {obj_num} missing /TrimBox"
            );
        }
    }
    assert!(page_count >= 1, "{label}: expected at least one page");
}

fn assert_fragment_tree_invariants(label: &str, tree: &FragmentTree, allow_outer_margin: bool) {
    assert!(!tree.pages.is_empty(), "{label}: empty FragmentTree");
    assert!(
        tree.convergence.converged,
        "{label}: layout did not converge after {} passes",
        tree.convergence.passes
    );

    let mut notdef_runs = 0usize;
    let mut margin_x_over = Vec::new();
    let mut margin_y_over = Vec::new();
    let mut svg_text_overlaps = Vec::new();

    for page in &tree.pages {
        let pno = page.page_number;
        let cx0 = page.margin_pt.left;
        let _cy0 = page.margin_pt.top;
        let cx1 = if allow_outer_margin {
            page.size.width_pt - 4.0
        } else {
            page.size.width_pt - page.margin_pt.right
        };
        let cy1 = page.size.height_pt - page.margin_pt.bottom;

        let mut svg_boxes = Vec::new();
        let mut text_boxes = Vec::new();

        for ti in &page.items {
            match &ti.item {
                DrawItem::Svg { rect, .. } => {
                    svg_boxes.push((rect.x, rect.y, rect.x + rect.w, rect.y + rect.h));
                    if rect.x + rect.w > cx1 + 8.0 {
                        margin_x_over.push((pno, rect.x + rect.w - cx1, "<svg>".to_owned()));
                    }
                    if rect.y + rect.h > cy1 + 8.0 {
                        margin_y_over.push((pno, rect.y + rect.h - cy1, "<svg>".to_owned()));
                    }
                }
                DrawItem::TextRun {
                    x,
                    baseline_y,
                    font_size_pt,
                    text,
                    glyphs,
                    advance_pt,
                    rotation_deg,
                    ..
                } => {
                    if glyphs.iter().any(|g| g.glyph_id == 0) {
                        notdef_runs += 1;
                    }
                    if matches!(ti.tag, SemanticTag::Artifact) {
                        continue;
                    }
                    let is_vert_upright = glyphs.iter().any(|g| g.y_advance_pt.abs() > 0.1);
                    if !is_vert_upright && rotation_deg.abs() < 1.0 {
                        if *x + *advance_pt > cx1 + 6.0 {
                            margin_x_over.push((pno, *x + *advance_pt - cx1, text.clone()));
                        }
                        if *baseline_y > cy1 + 8.0 {
                            margin_y_over.push((pno, *baseline_y - cy1, text.clone()));
                        }
                        if *advance_pt > 1.0 {
                            let bx0 = *x + 0.5;
                            let by0 = *baseline_y - *font_size_pt * 0.72;
                            let bx1 = *x + *advance_pt - 0.5;
                            let by1 = *baseline_y + *font_size_pt * 0.18;
                            if bx1 > bx0 && by1 > by0 {
                                text_boxes.push((bx0, by0, bx1, by1, text.clone()));
                            }
                        }
                    } else if is_vert_upright {
                        if *x < cx0 - 8.0 || *x > cx1 + 8.0 {
                            margin_x_over.push((pno, *x - cx0, text.clone()));
                        }
                        if *baseline_y + *advance_pt > cy1 + 18.0 {
                            margin_y_over.push((
                                pno,
                                *baseline_y + *advance_pt - cy1,
                                text.clone(),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }

        for (ax0, ay0, ax1, ay1, at) in &text_boxes {
            for &(sx0, sy0, sx1, sy1) in &svg_boxes {
                let ox = ax1.min(sx1) - ax0.max(sx0);
                let oy = ay1.min(sy1) - ay0.max(sy0);
                if ox > 3.0 && oy > 3.0 {
                    svg_text_overlaps.push((pno, ox, oy, at.clone()));
                }
            }
        }
    }

    assert_eq!(notdef_runs, 0, "{label}: found {notdef_runs} .notdef runs");
    assert!(
        margin_x_over.is_empty(),
        "{label}: horizontal margin overflow: {:?}",
        &margin_x_over[..margin_x_over.len().min(5)]
    );
    assert!(
        margin_y_over.is_empty(),
        "{label}: vertical margin overflow: {:?}",
        &margin_y_over[..margin_y_over.len().min(5)]
    );
    assert!(
        svg_text_overlaps.is_empty(),
        "{label}: svg/text overlap: {:?}",
        &svg_text_overlaps[..svg_text_overlaps.len().min(5)]
    );
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn v11_offline_pdf_standards_matrix_audit() {
    let fonts = load_fonts();
    let cmyk_icc = build_minimal_cmyk_icc_profile();

    let rich_html = format!(
        r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  @page {{ size: A5; margin: 16mm; @bottom-center {{ content: counter(page); font-size: 8pt; }} }}
  blockquote {{ border-left: 3pt solid #2b6cb0; padding-left: 8pt; margin: 8pt 0; }}
  .fn {{ float: footnote; }}
  table {{ border-collapse: collapse; width: 100%; margin: 8pt 0; }}
  th, td {{ border: 0.5pt solid #889; padding: 3pt 5pt; }}
</style></head><body>
  <h1 id="top">Standards Matrix</h1>
  <nav role="doc-toc"><ul><li><a href="#sec-a">Section A</a></li></ul></nav>
  <h3>Skipped Heading Level</h3>
  <p>External link: <a href="https://example.com">Example</a>.<span class="fn">Footnote body.</span></p>
  <blockquote><p>Blockquote with decorative bar.</p></blockquote>
  <h2 id="sec-a">Section A</h2>
  <ul><li>Alpha</li><li>Beta</li></ul>
  <table>
    <thead><tr><th scope="col">Key</th><th scope="col">Val</th></tr></thead>
    <tbody>
      <tr><td>Mode</td><td>Strict</td></tr>
      <tr><td>Empty</td><td></td></tr>
    </tbody>
  </table>
  <figure><img src="{SVG_SAMPLE_DATA_URI}" alt="Vector sample"></figure>
  <figure><img src="{PNG_1X1_BLUE_DATA_URI}" alt="Raster sample" style="width:20pt;height:20pt;"></figure>
  <math display="block"><mi>y</mi><mo>=</mo><mfrac><mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow><mn>2</mn></mfrac></math>
</body></html>"##
    );

    let vertical_html = r#"<!doctype html>
<html lang="ja"><head><meta charset="utf-8"><style>
  @page { size: A5; margin: 16mm; }
  html { writing-mode: vertical-rl; }
  .tcy { text-combine-upright: all; }
  .em { text-emphasis: filled dot; }
</style></head><body>
  <h1>縦書き規格監査</h1>
  <p><ruby>日本語<rt>にほんご</rt></ruby>の<span class="em">縦書き</span>令和<span class="tcy">8</span>年。葛&#xE0100;飾区。</p>
</body></html>"#;

    let cmyk_no_bleed = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; }
  h1 { color: device-cmyk(0.85, 0.25, 0.0, 0.1); }
  p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
</style></head><body>
  <h1>PDF/X-4 No Bleed</h1>
  <p>CMYK proof verifying /TrimBox without bleed/marks.</p>
</body></html>"#;

    let cmyk_with_bleed = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  @page { size: A5; margin: 15mm; bleed: 3mm; marks: crop cross; }
  h1 { color: device-cmyk(0.85, 0.25, 0.0, 0.1); }
  p { color: device-cmyk(0.0, 0.0, 0.0, 0.9); }
</style></head><body>
  <h1>PDF/X-4 With Bleed</h1>
  <p>CMYK proof with bleed, crop marks, and registration marks.</p>
</body></html>"#;

    for (doc_name, html, lang) in [
        ("horizontal-rich", rich_html.as_str(), "en"),
        ("vertical-ja", vertical_html, "ja"),
    ] {
        for std in [
            PdfStandard::PdfA2b,
            PdfStandard::PdfA4,
            PdfStandard::PdfUa1,
            PdfStandard::PdfA2bUa1,
        ] {
            let opts = PdfOptions {
                title: Some(format!("Audit {doc_name}")),
                lang: Some(lang.to_owned()),
                tagged: true,
                standard: std,
                enable_links: true,
                cmyk_profile: None,
                output_intent_name: None,
            };
            let (tree, pdf_a) = render_html_to_pdf(html, &[], &fonts, &opts).unwrap();
            let (_, pdf_b) = render_html_to_pdf(html, &[], &fonts, &opts).unwrap();
            assert_eq!(pdf_a, pdf_b, "{doc_name}/{std:?}: non-deterministic PDF");
            assert!(count_non_white_pixels(&pdf_a, 0) > 200);

            if doc_name == "horizontal-rich" {
                // Decorative blockquote accent bars must be tagged as Artifact.
                let leaked_bar = tree.pages.iter().any(|p| {
                    p.items.iter().any(|ti| {
                        matches!(ti.item, DrawItem::Line { .. })
                            && matches!(ti.tag, SemanticTag::BlockQuote)
                    })
                });
                assert!(
                    !leaked_bar,
                    "{doc_name}/{std:?}: decorative accent bar leaked as BlockQuote"
                );
            }

            if std == PdfStandard::PdfA4 {
                assert!(
                    pdf_a.starts_with(b"%PDF-2.0"),
                    "{doc_name}: PDF/A-4 must use %PDF-2.0 header"
                );
                let text = String::from_utf8_lossy(&pdf_a);
                assert!(
                    text.contains("pdfaid:part>4<") || text.contains("pdfaid:part=\"4\""),
                    "{doc_name}: PDF/A-4 missing pdfaid:part=4"
                );
                assert!(
                    text.contains("pdfaid:rev>2020<") || text.contains("pdfaid:rev=\"2020\""),
                    "{doc_name}: PDF/A-4 missing pdfaid:rev=2020"
                );
            }

            if matches!(std, PdfStandard::PdfUa1 | PdfStandard::PdfA2bUa1) {
                for marker in [
                    b"/StructTreeRoot".as_slice(),
                    b"/MarkInfo".as_slice(),
                    b"/Lang".as_slice(),
                    b"/DisplayDocTitle".as_slice(),
                ] {
                    assert!(
                        contains_bytes(&pdf_a, marker),
                        "{doc_name}/{std:?}: missing {}",
                        String::from_utf8_lossy(marker)
                    );
                }
                if doc_name == "horizontal-rich" {
                    assert!(
                        !contains_bytes(&pdf_a, b"/S /H3") && !contains_bytes(&pdf_a, b"/S/H3"),
                        "{doc_name}/{std:?}: skipped heading h1 -> h3 must clamp to H2"
                    );
                }
            }
        }
    }

    for (label, html) in [
        ("pdfx4-no-bleed", cmyk_no_bleed),
        ("pdfx4-with-bleed", cmyk_with_bleed),
    ] {
        let opts = PdfOptions {
            title: Some(format!("Prepress {label}")),
            lang: Some("en".to_owned()),
            tagged: true,
            standard: PdfStandard::PdfX4,
            enable_links: true,
            cmyk_profile: Some(cmyk_icc.clone()),
            output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
        };
        let (_, pdf_a) = render_html_to_pdf(html, &[], &fonts, &opts).unwrap();
        let (_, pdf_b) = render_html_to_pdf(html, &[], &fonts, &opts).unwrap();
        assert_eq!(pdf_a, pdf_b, "{label}: non-deterministic PDF/X-4 bytes");
        assert_pdfx4_invariants(label, &pdf_a);
        assert!(count_non_white_pixels(&pdf_a, 0) > 200);
    }
}

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn v11_seven_archetype_corpus_visual_and_geometric_audit() {
    let fonts = load_fonts();
    let root = repo_root();

    let render_md = |rel: &str, page_size: &str, mode: WritingMode| {
        let md = fs::read_to_string(root.join(rel)).expect("read fixture md");
        let html = render_standalone(
            &md,
            &RenderOptions {
                heading_ids: HeadingIds::Docs,
                footnotes: FootnoteMode::InlinePaged,
                sectionize: true,
                highlight_code: false,
                ..RenderOptions::default()
            },
            None,
            &StandaloneOptions {
                page_size: Some(page_size.to_owned()),
                writing_mode: mode,
                paged_footnotes_css: true,
                print_styles: true,
                ..StandaloneOptions::default()
            },
        )
        .expect("render standalone md");
        (html, Vec::<&str>::new())
    };

    let (hbook_html, _) = render_md(
        "tests/fixtures/typesetting/01-horizontal-book.md",
        "A4",
        WritingMode::Horizontal,
    );
    let (vbook_html, _) = render_md(
        "tests/fixtures/typesetting/02-vertical-ja-book.md",
        "JIS-B5",
        WritingMode::Vertical,
    );
    let legislation_html = fs::read_to_string(root.join("examples/legislation/comparison.html"))
        .expect("read comparison.html");

    let multicol_float_html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 16mm; }
      .fl { float: left; width: 46pt; border: 0.75pt solid #336; padding: 4pt; margin: 0 6pt 4pt 0; }
      .cols { column-count: 2; column-gap: 12pt; column-fill: balance; column-rule: 0.5pt solid #999; clear: both; }
    </style></head><body>
      <h1>Columns &amp; Floats</h1>
      <div class="fl">Float</div>
      <p>Body text wrapping smoothly beside a left float box before entering balanced columns.</p>
      <div class="cols">
        <p>First balanced column text validating deterministic equalization across columns.</p>
        <p>Second balanced column text validating rule placement and clean vertical bounds.</p>
      </div>
    </body></html>"#;

    let mathml_html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 16mm; }
    </style></head><body>
      <h1>2D MathML Layout</h1>
      <math display="block">
        <mi>x</mi><mo>=</mo>
        <mfrac>
          <mrow><mo>-</mo><mi>b</mi><mo>&#x00B1;</mo><msqrt><mrow><msup><mi>b</mi><mn>2</mn></msup><mo>-</mo><mn>4</mn><mi>a</mi><mi>c</mi></mrow></msqrt></mrow>
          <mrow><mn>2</mn><mi>a</mi></mrow>
        </mfrac>
      </math>
    </body></html>"#;

    let bidi_html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 16mm; }
    </style></head><body>
      <h1>BiDi RTL Audit</h1>
      <p>English prefix <span dir="rtl">אבג (123)</span> English suffix.</p>
      <p dir="rtl">שלום עולם (2026) — טקסט מימין לשמאל.</p>
    </body></html>"#;

    let notes_index_html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 18mm 28mm 18mm 18mm; }
      .fn { float: footnote; }
      .sn { float: sidenote; }
    </style></head><body>
      <h1>Notes &amp; Index</h1>
      <p>Body paragraph referencing <span data-index="Pagination" data-index-sub="Footnotes">pagination</span><span class="fn">Primary footnote note.</span> and <span data-index="Sidenote">sidenotes</span><span class="sn">Outer margin note.</span>.</p>
      <section role="doc-index" style="break-before: page; column-count: 2;"><h2>Index</h2></section>
    </body></html>"#;

    let archetypes = [
        ("horizontal-book", hbook_html.as_str(), "ja", true),
        ("vertical-ja-book", vbook_html.as_str(), "ja", true),
        (
            "legislation-comparison",
            legislation_html.as_str(),
            "ja",
            false,
        ),
        ("balanced-multicol-float", multicol_float_html, "en", true),
        ("mathml-2d", mathml_html, "en", true),
        ("bidi-rtl", bidi_html, "en", true),
        ("footnotes-sidenotes-index", notes_index_html, "en", true),
    ];

    for (name, html, lang, check_geom) in archetypes {
        let opts = PdfOptions {
            title: Some(format!("Corpus Audit: {name}")),
            lang: Some(lang.to_owned()),
            ..Default::default()
        };
        let (tree, pdf_a) = render_html_to_pdf(html, &[], &fonts, &opts)
            .unwrap_or_else(|e| panic!("{name}: render failed: {e:?}"));
        let (_, pdf_b) = render_html_to_pdf(html, &[], &fonts, &opts)
            .unwrap_or_else(|e| panic!("{name}: repeat render failed: {e:?}"));
        assert_eq!(pdf_a, pdf_b, "{name}: PDF output must be byte-identical");
        assert!(tree.convergence.converged, "{name}: did not converge");
        if check_geom {
            assert_fragment_tree_invariants(name, &tree, name == "footnotes-sidenotes-index");
        } else {
            assert!(!tree.pages.is_empty(), "{name}: empty pages");
            let notdef = tree.pages.iter().any(|p| {
                p.items.iter().any(|ti| {
                    matches!(&ti.item, DrawItem::TextRun { glyphs, .. } if glyphs.iter().any(|g| g.glyph_id == 0))
                })
            });
            assert!(!notdef, "{name}: unexpected .notdef glyph");
        }
        let png_a = rasterize_page(&pdf_a, 0, 1.0);
        let png_b = rasterize_page(&pdf_b, 0, 1.0);
        assert_eq!(
            png_a, png_b,
            "{name}: rasterized PNG must be byte-identical"
        );
        assert!(
            count_non_white_pixels(&pdf_a, 0) > 150,
            "{name}: page 1 raster appears blank"
        );
    }
}
