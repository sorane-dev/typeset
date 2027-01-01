// SPDX-License-Identifier: MIT OR Apache-2.0

//! End-to-end integration tests for commercial publishing v1.7 features (P1–P6):
//! - P1: Composite `@font-face` metrics (`size-adjust`, `ascent-override`, `descent-override`,
//!   `line-gap-override`, `-sorane-baseline-shift`) & `-sorane-mojigumi-preset`
//! - P2: Pure Rust ICC RGB→CMYK CMM (`mft1` LUT + analytic fallback, 4 rendering intents + BPC),
//!   vector/gradient/FlateDecode raster CMYK separation, single-plate proofs (`SeparationPlate`),
//!   TAC heatmap proof overlay, and standalone HTML preflight certificate
//! - P3: Spine-spanning spread figures (`-sorane-spread-span: both`, LTR & `vertical-rl`),
//!   book structure / signature planner (`analyze_book_structure`), and `@page` running header
//!   auto-shrink (`-sorane-running-fit: shrink`) & ellipsis (`text-overflow: ellipsis`)
//! - P4: Japanese Gojuon index auto-grouping & JIS X 4061 reading normalization
//! - P5: Visual revision diff & redline proof PDF (`diff_fragment_trees`, `build_revision_proof_tree`)
//! - P6: OpenType `COLR` v0/v1 color font vector rendering & `PdfStandard::PdfX6` (ISO 15930-9:2020)

use std::{fs, sync::Arc};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use sorane_typeset::{
    diff::{DiffChangeKind, build_revision_proof_tree, diff_fragment_trees},
    font::{FontBundle, FontRole},
    ja::{ja_gojuon_group_heading, normalize_ja_gojuon_key},
    layout::{DrawItem, SemanticTag, paginate_document},
    pdf::{
        IccCmykTransform, PdfMetadata, PdfOptions, PdfStandard, PrepressOptions, RenderingIntent,
        SeparationPlate, audit_pdfx4_bytes, audit_pdfx6_bytes, preflight_fragment_tree,
        preflight_pdf, preflight_report_to_html, render_pdf, render_pdf_with_prepress,
    },
    prepare_document, render_html_to_pdf_with_prepress,
    style::MojigumiPreset,
};

fn load_test_fonts() -> FontBundle {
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
            FontRole::Mono,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ),
        (
            FontRole::CjkFallback,
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        ),
    ] {
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed reading font {path}: {e}"));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

fn make_minimal_cmyk_icc(major: u8, minor_nibble: u8) -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = major;
    icc[9] = minor_nibble << 4;
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"Lab ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

/// Build a synthetic valid ICC v2.1 CMYK `prtr` profile with a real `B2A0`/`B2A1` `mft1` (3->4)
/// 2x2x2 CLUT so the Pure Rust CMM exercises its real ICC LUT path (Lab PCS -> CMYK).
fn make_cmyk_icc_with_mft1_lut() -> Vec<u8> {
    // Build a 2x2x2 Lab->CMYK mft1 LUT (3 input channels, 4 output channels, grid = 2):
    // Lab axes in mft1: L* in [0, 100], a* in [-128, 127], b* in [-128, 127].
    // Map each grid corner (l_i, a_i, b_i) -> plausible CMYK bytes.
    let mut lut = Vec::new();
    lut.extend_from_slice(b"mft1");
    lut.extend_from_slice(&[0u8; 4]); // reserved
    lut.push(3); // input channels (Lab)
    lut.push(4); // output channels (CMYK)
    lut.push(2); // grid points per dimension (2^3 = 8 entries)
    lut.push(0); // padding
    // 3x3 identity matrix in s15Fixed16 (1.0 = 0x0001_0000)
    let identity: [i32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x10000];
    for v in identity {
        lut.extend_from_slice(&v.to_be_bytes());
    }
    // 3 input tables of 256 bytes (identity)
    for _ in 0..3 {
        for i in 0u16..256 {
            lut.push(i as u8);
        }
    }
    // CLUT: 2 * 2 * 2 * 4 = 32 bytes (ordered L outer, a middle, b inner)
    for l in 0..2 {
        for a in 0..2 {
            for b in 0..2 {
                // High L -> low ink; positive a -> magenta; positive b -> yellow; negative a -> cyan
                let k = if l == 0 { 220u8 } else { 0u8 };
                let c = if a == 0 && l == 1 { 210u8 } else { 20u8 };
                let m = if a == 1 && l == 1 { 210u8 } else { 15u8 };
                let y = if b == 1 && l == 1 { 200u8 } else { 10u8 };
                // Pure white corner (l=1, a=mid, b=mid) is interpolated, keep high L corners clean
                let (c, m, y, k) = if l == 1 && a == 0 && b == 0 {
                    (200, 0, 0, 0)
                } else if l == 1 && a == 1 && b == 1 {
                    (0, 220, 210, 0)
                } else {
                    (c, m, y, k)
                };
                lut.extend_from_slice(&[c, m, y, k]);
            }
        }
    }
    // 4 output tables of 256 bytes (identity)
    for _ in 0..4 {
        for i in 0u16..256 {
            lut.push(i as u8);
        }
    }

    let tag_count: u32 = 2; // B2A0, B2A1
    let header_and_table_len = 128 + 4 + (tag_count as usize) * 12;
    let lut_offset = (header_and_table_len + 3) & !3;
    let lut_len = lut.len();
    let total_len = (lut_offset + lut_len + 3) & !3;

    let mut icc = vec![0u8; total_len];
    icc[0..4].copy_from_slice(&(total_len as u32).to_be_bytes());
    icc[8] = 2;
    icc[9] = 0x10;
    icc[12..16].copy_from_slice(b"prtr");
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(b"Lab ");
    icc[36..40].copy_from_slice(b"acsp");
    icc[128..132].copy_from_slice(&tag_count.to_be_bytes());
    // Tag 0: B2A0
    icc[132..136].copy_from_slice(b"B2A0");
    icc[136..140].copy_from_slice(&(lut_offset as u32).to_be_bytes());
    icc[140..144].copy_from_slice(&(lut_len as u32).to_be_bytes());
    // Tag 1: B2A1 (shared LUT)
    icc[144..148].copy_from_slice(b"B2A1");
    icc[148..152].copy_from_slice(&(lut_offset as u32).to_be_bytes());
    icc[152..156].copy_from_slice(&(lut_len as u32).to_be_bytes());
    icc[lut_offset..lut_offset + lut_len].copy_from_slice(&lut);
    icc
}

/// Minimal clean-room 4x4 8-bit RGB PNG encoded with an uncompressed zlib stored block (RFC 1951).
fn make_synthetic_rgb_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let w = 4u32;
    let h = 4u32;
    let mut row = Vec::with_capacity(1 + (w as usize) * 3);
    row.push(0u8); // filter type 0 (None)
    for _ in 0..w {
        row.extend_from_slice(&[r, g, b]);
    }
    let mut raw = Vec::with_capacity(row.len() * (h as usize));
    for _ in 0..h {
        raw.extend_from_slice(&row);
    }
    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]); // zlib header
    zlib.push(0x01); // BFINAL=1, BTYPE=00 (stored)
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit TrueColor RGB
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn pdf_contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn rasterize_page(pdf_bytes: &[u8], page_index: usize, scale: f32) -> hayro::vello_cpu::Pixmap {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let pages = pdf.pages();
    let cache = RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    render(&pages[page_index], &cache, &interp, &rs, &ps)
}

/// Inject clean-room `COLR` v0 + `CPAL` v0 tables into an existing TrueType SFNT font
/// mapping `base_gid` to two colored layers: `layer1_gid` in vivid red and `layer2_gid` in vivid blue.
fn inject_colr_v0_cpal_tables(
    ttf_bytes: &[u8],
    base_gid: u16,
    layer1_gid: u16,
    layer2_gid: u16,
) -> Vec<u8> {
    let sfnt_ver = &ttf_bytes[0..4];
    let num_tables = u16::from_be_bytes([ttf_bytes[4], ttf_bytes[5]]) as usize;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(num_tables + 2);
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag: [u8; 4] = ttf_bytes[rec..rec + 4].try_into().unwrap();
        let offset = u32::from_be_bytes(ttf_bytes[rec + 8..rec + 12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(ttf_bytes[rec + 12..rec + 16].try_into().unwrap()) as usize;
        if &tag == b"COLR" || &tag == b"CPAL" {
            continue;
        }
        let mut data = ttf_bytes[offset..offset + length].to_vec();
        if &tag == b"head" && data.len() >= 12 {
            data[8..12].copy_from_slice(&0u32.to_be_bytes());
        }
        tables.push((tag, data));
    }

    // COLR v0 table: 1 BaseGlyphRecord -> 2 LayerRecords
    let mut colr = Vec::new();
    colr.extend_from_slice(&0u16.to_be_bytes()); // version = 0
    colr.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords = 1
    colr.extend_from_slice(&14u32.to_be_bytes()); // baseGlyphRecordsOffset = 14
    colr.extend_from_slice(&20u32.to_be_bytes()); // layerRecordsOffset = 20
    colr.extend_from_slice(&2u16.to_be_bytes()); // numLayerRecords = 2
    // BaseGlyphRecord
    colr.extend_from_slice(&base_gid.to_be_bytes());
    colr.extend_from_slice(&0u16.to_be_bytes()); // firstLayerIndex = 0
    colr.extend_from_slice(&2u16.to_be_bytes()); // numLayers = 2
    // LayerRecord 0 (palette 0: red)
    colr.extend_from_slice(&layer1_gid.to_be_bytes());
    colr.extend_from_slice(&0u16.to_be_bytes());
    // LayerRecord 1 (palette 1: blue)
    colr.extend_from_slice(&layer2_gid.to_be_bytes());
    colr.extend_from_slice(&1u16.to_be_bytes());

    // CPAL v0 table: 1 palette with 2 BGRA entries (red, blue)
    let mut cpal = Vec::new();
    cpal.extend_from_slice(&0u16.to_be_bytes()); // version = 0
    cpal.extend_from_slice(&2u16.to_be_bytes()); // numPaletteEntries = 2
    cpal.extend_from_slice(&1u16.to_be_bytes()); // numPalettes = 1
    cpal.extend_from_slice(&2u16.to_be_bytes()); // numColorRecords = 2
    cpal.extend_from_slice(&14u32.to_be_bytes()); // colorRecordsArrayOffset = 14
    cpal.extend_from_slice(&0u16.to_be_bytes()); // colorRecordIndices[0] = 0
    cpal.extend_from_slice(&[0u8, 0u8, 225u8, 255u8]); // BGRA red
    cpal.extend_from_slice(&[225u8, 0u8, 0u8, 255u8]); // BGRA blue

    tables.push((*b"COLR", colr));
    tables.push((*b"CPAL", cpal));
    tables.sort_by_key(|(tag, _)| *tag);

    let n = tables.len() as u16;
    let max_pow2 = 1u16 << (15 - n.leading_zeros());
    let search_range = max_pow2 * 16;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = n * 16 - search_range;

    let mut out = Vec::new();
    out.extend_from_slice(sfnt_ver);
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut cur_offset = 12 + (tables.len() * 16);
    let mut head_offset = None;
    for (tag, data) in &tables {
        let len = data.len();
        let padded_len = (len + 3) & !3;
        let mut checksum = 0u32;
        for chunk in data.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            checksum = checksum.wrapping_add(u32::from_be_bytes(b));
        }
        if tag == b"head" {
            head_offset = Some(cur_offset);
        }
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(cur_offset as u32).to_be_bytes());
        out.extend_from_slice(&(len as u32).to_be_bytes());
        cur_offset += padded_len;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    if let Some(ho) = head_offset {
        let mut total_sum = 0u32;
        for chunk in out.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            total_sum = total_sum.wrapping_add(u32::from_be_bytes(b));
        }
        let adj = 0xB1B0_AFBAu32.wrapping_sub(total_sum);
        out[ho + 8..ho + 12].copy_from_slice(&adj.to_be_bytes());
    }
    out
}

// ============================================================================
// P1: Composite @font-face metrics & -sorane-mojigumi-preset
// ============================================================================

#[test]
fn p1_composite_font_size_adjust_and_baseline_shift_horizontal_and_vertical() {
    let base_fonts = load_test_fonts();
    let html_plain = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 15mm; }
      body { font-size: 12pt; }
    </style></head><body><p>Hello 世界</p></body></html>"#;

    let html_composite = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 15mm; }
      @font-face {
        font-family: "CompLatin";
        src: local("DejaVu Sans");
        size-adjust: 85%;
        ascent-override: 92%;
        descent-override: 22%;
        line-gap-override: 5%;
        -sorane-baseline-shift: 0.1em;
      }
      body { font-family: "CompLatin", sans-serif; font-size: 12pt; }
    </style></head><body><p>Hello 世界</p></body></html>"#;

    let doc_plain = prepare_document(html_plain, &[]);
    let fonts_plain = base_fonts.effective_for_stylesheet(&doc_plain.stylesheet);
    let tree_plain = paginate_document(&doc_plain, &fonts_plain).unwrap();

    let doc_comp = prepare_document(html_composite, &[]);
    let fonts_comp = base_fonts.effective_for_stylesheet(&doc_comp.stylesheet);
    let tree_comp = paginate_document(&doc_comp, &fonts_comp).unwrap();

    let plain_run = tree_plain.pages[0]
        .items
        .iter()
        .find_map(|it| match &it.item {
            DrawItem::TextRun {
                text,
                font_size_pt,
                baseline_y,
                ..
            } if text.contains("Hello") => Some((*font_size_pt, *baseline_y)),
            _ => None,
        })
        .expect("plain Hello TextRun");
    let comp_run = tree_comp.pages[0]
        .items
        .iter()
        .find_map(|it| match &it.item {
            DrawItem::TextRun {
                text,
                font_size_pt,
                baseline_y,
                ..
            } if text.contains("Hello") => Some((*font_size_pt, *baseline_y)),
            _ => None,
        })
        .expect("composite Hello TextRun");

    assert!(
        (plain_run.0 - 12.0).abs() < 0.05,
        "baseline size should be 12pt, got {}",
        plain_run.0
    );
    assert!(
        (comp_run.0 - 10.2).abs() < 0.1,
        "size-adjust: 85% of 12pt should be ~10.2pt, got {}",
        comp_run.0
    );
    assert!(
        (comp_run.1 - plain_run.1).abs() > 0.2,
        "composite baseline-shift / ascent-override should shift baseline y (plain={}, comp={})",
        plain_run.1,
        comp_run.1
    );

    // Also verify vertical-rl composite Latin scaling + rotated cross-axis shift renders cleanly
    let html_vert = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 15mm; }
      @font-face {
        font-family: "CompLatin";
        src: local("DejaVu Sans");
        size-adjust: 85%;
        -sorane-baseline-shift: 0.08em;
      }
      body { writing-mode: vertical-rl; font-family: "CompLatin", sans-serif; font-size: 12pt; }
    </style></head><body><p>縦組とABCの合成フォント検証。</p></body></html>"#;
    let doc_v = prepare_document(html_vert, &[]);
    let fonts_v = base_fonts.effective_for_stylesheet(&doc_v.stylesheet);
    let tree_v = paginate_document(&doc_v, &fonts_v).unwrap();
    let pdf_v = render_pdf(&tree_v, &fonts_v, &PdfOptions::default()).unwrap();
    assert!(pdf_v.starts_with(b"%PDF-"));
}

#[test]
fn p1_mojigumi_preset_cascade_and_layout() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: 60mm 100mm; margin: 8mm; }
      p { font-size: 10pt; margin: 0 0 4pt 0; }
      .p-std { -sorane-mojigumi-preset: standard; }
      .p-han { -sorane-mojigumi-preset: yakumono-hankaku; }
      .p-gmat-han { -sorane-mojigumi-preset: gyomatsu-hankaku; }
      .p-gmat-zen { -sorane-mojigumi-preset: gyomatsu-zenkaku; }
    </style></head><body>
      <p class="p-std">「日本語」の（文字組み）、テスト。</p>
      <p class="p-han">「日本語」の（文字組み）、テスト。</p>
      <p class="p-gmat-han">「日本語」の（文字組み）、テスト。</p>
      <p class="p-gmat-zen">「日本語」の（文字組み）、テスト。</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let presets: Vec<MojigumiPreset> = doc
        .box_tree
        .boxes
        .iter()
        .map(|b| b.style.mojigumi_preset())
        .collect();
    assert!(presets.contains(&MojigumiPreset::Standard));
    assert!(presets.contains(&MojigumiPreset::YakumonoHankaku));
    assert!(presets.contains(&MojigumiPreset::GyomatsuHankaku));
    assert!(presets.contains(&MojigumiPreset::GyomatsuZenkaku));

    let tree = paginate_document(&doc, &fonts).unwrap();
    let pdf = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}

// ============================================================================
// P2: Pure Rust ICC RGB->CMYK CMM, Separation Plates, TAC Heatmap & HTML Cert
// ============================================================================

#[test]
fn p2_icc_cmm_mft1_lut_and_analytic_fallback_intents() {
    let lut_icc = make_cmyk_icc_with_mft1_lut();
    let minimal_icc = make_minimal_cmyk_icc(2, 1);

    for intent in [
        RenderingIntent::Perceptual,
        RenderingIntent::RelativeColorimetric,
        RenderingIntent::Saturation,
        RenderingIntent::AbsoluteColorimetric,
    ] {
        let lut_cmm = IccCmykTransform::from_cmyk_icc(&lut_icc, intent, true).unwrap();
        assert!(lut_cmm.uses_icc_lut(), "mft1 profile should use ICC LUT");
        let red_lut = lut_cmm.srgb_to_cmyk(230, 30, 30);
        let cyan_lut = lut_cmm.srgb_to_cmyk(20, 200, 220);
        assert_ne!(red_lut, cyan_lut, "LUT should distinguish red vs cyan");

        let fallback = IccCmykTransform::from_cmyk_icc(&minimal_icc, intent, true).unwrap();
        assert!(
            !fallback.uses_icc_lut(),
            "header-only ICC should fall back to analytic GCR"
        );
        let white = fallback.srgb_to_cmyk(255, 255, 255);
        assert_eq!(white, [0, 0, 0, 0], "pure white must map to 0 ink");
        let red = fallback.srgb_to_cmyk(220, 20, 20);
        assert!(
            red[1] > 150 && red[2] > 140 && red[0] <= 40,
            "red should be high M+Y, low C, got {red:?}"
        );
        let black = fallback.srgb_to_cmyk(0, 0, 0);
        let black_tac: u32 = black.iter().map(|&c| u32::from(c)).sum();
        assert!(
            black[3] >= 180 && black_tac <= 795,
            "black should have high K and GCR-clamped TAC (<= ~310%), got {black:?}"
        );
    }
}

#[test]
fn preflight_uses_the_same_process_inks_as_the_renderer() {
    let fonts = load_test_fonts();
    let icc = make_cmyk_icc_with_mft1_lut();
    let mut press = PrepressOptions::new()
        .with_convert_rgb_to_cmyk(true)
        .with_rendering_intent(RenderingIntent::RelativeColorimetric);
    let cmm = IccCmykTransform::from_cmyk_icc(
        &icc,
        press.rendering_intent,
        press.black_point_compensation,
    )
    .unwrap();
    let channels = cmm.srgb_to_cmyk(1, 2, 3);
    let total =
        (channels.iter().map(|&v| f32::from(v)).sum::<f32>() / 255.0 * 100.0).round() as u16;
    assert!(total > 0);
    press.tac_warning_pct = total.saturating_sub(2);
    press.tac_error_pct = total - 1;
    let opts = PdfOptions {
        title: Some("Ink limit".into()),
        standard: PdfStandard::PdfX4,
        cmyk_profile: Some(icc),
        ..PdfOptions::default()
    };
    let meta = PdfMetadata::new();
    let [c, m, y, k] = channels.map(|v| f32::from(v) / 255.0);
    let native = format!("device-cmyk({c},{m},{y},{k})");
    let mut outputs = Vec::new();
    for color in ["#010203", &native] {
        let html = format!("<p style='color:{color};font-size:18pt'>TEST</p>");
        let (tree, pdf) =
            render_html_to_pdf_with_prepress(&html, &[], &fonts, &opts, &meta, &press).unwrap();
        for report in [
            preflight_fragment_tree(&tree, &opts, &press),
            preflight_pdf(&tree, &pdf, &opts, &press),
        ] {
            assert_eq!(report.max_tac_pct, total);
            assert!(!report.passed);
            assert!(report.findings.iter().any(|f| f.code == "PF-02"));
        }
        let strict = press.clone().with_strict_preflight(true);
        let error = render_pdf_with_prepress(&tree, &fonts, &opts, &meta, &strict).unwrap_err();
        assert!(error.to_string().contains("PF-02"));
        outputs.push(pdf);
    }
    assert_eq!(outputs[0], outputs[1]);
    let doc = prepare_document("<p style='color:black'>K only</p>", &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let black = preflight_fragment_tree(&tree, &opts, &press);
    assert_eq!(black.max_tac_pct, 100);
    assert!(!black.findings.iter().any(|f| f.code == "PF-05"));

    let invalid = PdfOptions {
        cmyk_profile: Some(vec![0; 32]),
        ..PdfOptions::default()
    };
    let failed = preflight_fragment_tree(&tree, &invalid, &press);
    assert!(!failed.passed);
    assert_eq!(failed.error_count, 1);
    assert!(failed.findings.iter().any(|f| f.code == "PF-11"));
}

#[test]
fn preflight_enforces_each_pdfx_profile_version_limit() {
    let fonts = load_test_fonts();
    let doc = prepare_document("<p>Profile test</p>", &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let strict = PrepressOptions::new().with_strict_preflight(true);
    for (standard, limit) in [(PdfStandard::PdfX4, 2), (PdfStandard::PdfX6, 4)] {
        for minor in 2..=5 {
            let opts = PdfOptions {
                title: Some("ICC version".into()),
                standard,
                cmyk_profile: Some(make_minimal_cmyk_icc(4, minor)),
                ..PdfOptions::default()
            };
            let report = preflight_fragment_tree(&tree, &opts, &strict);
            assert_eq!(
                report.passed,
                minor <= limit,
                "{standard:?} 4.{minor}: {report:?}"
            );
            let rendered =
                render_pdf_with_prepress(&tree, &fonts, &opts, &PdfMetadata::new(), &strict);
            assert_eq!(rendered.is_ok(), minor <= limit, "{standard:?} 4.{minor}");
        }
    }
}

#[test]
fn p2_rgb_to_cmyk_separation_clears_pf04_and_renders_plates_heatmap_and_html_cert() {
    let fonts = load_test_fonts();
    let icc = make_cmyk_icc_with_mft1_lut();
    let png_b64 = base64_encode(&make_synthetic_rgb_png(220, 40, 30));

    let html = format!(
        r#"<!doctype html><html lang="ja"><head><style>
      @page {{ size: A5; margin: 15mm; bleed: 3mm; marks: japanese; }}
      h1 {{ color: #d02020; font-size: 16pt; }}
      .grad {{
        height: 20pt;
        background: linear-gradient(90deg, #1050c0, #e08010);
      }}
      .heavy {{
        background-color: device-cmyk(0.95, 0.90, 0.90, 0.85);
        color: #ffffff;
        padding: 4pt;
      }}
      img {{ width: 32pt; height: 32pt; }}
    </style></head><body>
      <h1>自動分版・TAC検証</h1>
      <div class="grad"></div>
      <div class="heavy">高インキ量 (360% TAC)</div>
      <p><img src="data:image/png;base64,{png_b64}" alt="red swatch"></p>
    </body></html>"#
    );

    let pdf_opts = PdfOptions {
        title: Some("CMYK Separation Test".to_owned()),
        lang: Some("ja".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfX4,
        enable_links: false,
        cmyk_profile: Some(icc),
        output_intent_name: Some("Japan Color 2001 Coated".to_owned()),
    };
    let meta = PdfMetadata::new().with_document_id("sep-test-001");

    // 1. Without convert_rgb_to_cmyk: PF-04 RGB warnings should appear
    let prepress_off = PrepressOptions::new();
    let doc = prepare_document(&html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let pdf_off = render_pdf_with_prepress(&tree, &fonts, &pdf_opts, &meta, &prepress_off).unwrap();
    let report_off = preflight_pdf(&tree, &pdf_off, &pdf_opts, &prepress_off);
    assert!(
        report_off.findings.iter().any(|f| f.code == "PF-04"),
        "expected PF-04 RGB warning when convert_rgb_to_cmyk is false"
    );

    // 2. With convert_rgb_to_cmyk: PF-04 cleared, DeviceCMYK emitted, PDF/X-4 passes, deterministic
    let prepress_on = PrepressOptions::new()
        .with_convert_rgb_to_cmyk(true)
        .with_rendering_intent(RenderingIntent::RelativeColorimetric)
        .with_black_point_compensation(true);
    let pdf_on_1 = render_pdf_with_prepress(&tree, &fonts, &pdf_opts, &meta, &prepress_on).unwrap();
    let pdf_on_2 = render_pdf_with_prepress(&tree, &fonts, &pdf_opts, &meta, &prepress_on).unwrap();
    assert_eq!(
        pdf_on_1, pdf_on_2,
        "CMYK-separated PDF/X-4 must be deterministic"
    );
    assert!(pdf_contains(&pdf_on_1, b"/DeviceCMYK"));

    let audit = audit_pdfx4_bytes(&pdf_on_1);
    assert!(
        audit.is_empty(),
        "CMYK-separated PDF/X-4 should pass strict audit, got: {audit:?}"
    );
    let report_on = preflight_pdf(&tree, &pdf_on_1, &pdf_opts, &prepress_on);
    assert!(
        !report_on.findings.iter().any(|f| f.code == "PF-04"),
        "convert_rgb_to_cmyk should eliminate PF-04 RGB warnings, got: {:?}",
        report_on.findings
    );
    assert!(
        report_on.max_tac_pct >= 350,
        "expected high TAC from .heavy block, got {}%",
        report_on.max_tac_pct
    );

    // 3. HTML preflight certificate
    let cert_html = preflight_report_to_html(&report_on);
    assert!(cert_html.starts_with("<!DOCTYPE html>"));
    assert!(cert_html.contains(&report_on.standard));
    assert!(cert_html.contains(&format!("{}%", report_on.max_tac_pct)));
    assert_eq!(cert_html, preflight_report_to_html(&report_on));

    // 4. Single-plate separation proofs (C/M/Y/K) & TAC heatmap
    let cyan_pdf = render_pdf_with_prepress(
        &tree,
        &fonts,
        &pdf_opts,
        &meta,
        &prepress_on
            .clone()
            .with_separation_plate(Some(SeparationPlate::Cyan)),
    )
    .unwrap();
    let magenta_pdf = render_pdf_with_prepress(
        &tree,
        &fonts,
        &pdf_opts,
        &meta,
        &prepress_on
            .clone()
            .with_separation_plate(Some(SeparationPlate::Magenta)),
    )
    .unwrap();
    assert_ne!(cyan_pdf, magenta_pdf, "C plate and M plate must differ");
    let _ = rasterize_page(&cyan_pdf, 0, 0.5);
    let _ = rasterize_page(&magenta_pdf, 0, 0.5);

    let heatmap_pdf = render_pdf_with_prepress(
        &tree,
        &fonts,
        &pdf_opts,
        &meta,
        &prepress_on.clone().with_tac_heatmap(true),
    )
    .unwrap();
    assert_ne!(heatmap_pdf, pdf_on_1);
    let _ = rasterize_page(&heatmap_pdf, 0, 0.5);
}

#[test]
fn link_annotations_and_ink_proofs_follow_the_text_advance() {
    use hayro::hayro_syntax::object::{Array, Dict, Rect, String as PdfString};

    let mut fonts = FontBundle::new();
    let ipa = fs::read("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf").unwrap();
    fonts.add_font(FontRole::Regular, ipa, 0).unwrap();
    for (mode, label, vertical) in [
        ("horizontal-tb", "市民のための利用案内", false),
        ("vertical-rl", "ABCDEFGHIJKLMN", true),
        ("vertical-rl", "市民のための利用案内", true),
    ] {
        let html = format!(
            r#"<html lang="ja"><style>@page {{size:A5;margin:16mm}}
            html {{writing-mode:{mode}}} body,p {{margin:0;font-size:13pt}}
            a {{color:device-cmyk(.95,.95,.95,.95)}}</style>
            <body><p><a href="https://example.org/">{label}</a></p></body></html>"#
        );
        let tree = paginate_document(&prepare_document(&html, &[]), &fonts).unwrap();
        let proof = render_pdf_with_prepress(
            &tree,
            &fonts,
            &PdfOptions::default(),
            &PdfMetadata::default(),
            &PrepressOptions::default().with_tac_heatmap(true),
        )
        .unwrap();
        let pdf = Pdf::new(Arc::new(proof.clone())).unwrap();
        let annotations = pdf.pages()[0].raw().get::<Array<'_>>(b"Annots").unwrap();
        let link = annotations.iter::<Dict<'_>>().next().unwrap();
        let action = link.get::<Dict<'_>>(b"A").unwrap();
        assert_eq!(
            action.get::<PdfString<'_>>(b"URI").unwrap().as_bytes(),
            b"https://example.org/"
        );
        let rect = link.get::<Rect>(b"Rect").unwrap();
        let (long, short) = if vertical {
            (rect.height(), rect.width())
        } else {
            (rect.width(), rect.height())
        };
        assert!(long >= 90. && short < 20., "{mode} {label} {rect:?}");

        // Inspect the far half of the clickable area in the rendered proof. PDF
        // coordinates start at bottom left, while the raster starts at top left.
        let raster = rasterize_page(&proof, 0, 1.0);
        let page_h = f64::from(tree.pages[0].size.height_pt);
        let x0 = if vertical {
            rect.x0
        } else {
            rect.x0 + long / 2.
        };
        let y0 = page_h - rect.y1 + if vertical { long / 2. } else { 0. };
        let red = raster
            .data()
            .chunks(usize::from(raster.width()))
            .take((page_h - rect.y0) as usize)
            .skip(y0 as usize)
            .flat_map(|row| row.iter().take(rect.x1 as usize).skip(x0 as usize))
            .filter(|px| px.r.saturating_sub(px.g) > 40)
            .count();
        assert!(red > 100, "missing ink warning over {mode} {label}: {red}");
    }
}

// ============================================================================
// P3: Spread-spanning figures, Book structure plan & Running header fit
// ============================================================================

#[cfg_attr(
    not(feature = "svg"),
    ignore = "fixture requires embedded SVG rendering"
)]
#[test]
fn p3_spread_spanning_figure_horizontal_ltr_and_vertical_rl() {
    let fonts = load_test_fonts();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="300" viewBox="0 0 800 300">
      <rect x="0" y="0" width="400" height="300" fill="#c0392b"/>
      <rect x="400" y="0" width="400" height="300" fill="#2980b9"/>
    </svg>"##;

    let html_ltr = format!(
        r#"<!doctype html><html lang="en"><head><style>
      @page {{ size: A5; margin: 15mm; }}
      .sorane-spread-figure {{ -sorane-spread-span: both; }}
    </style></head><body>
      <p>Opening page text on page 1 (recto).</p>
      <figure class="sorane-spread-figure">
        {svg}
        <figcaption>Figure 1: Double-page architectural panorama.</figcaption>
      </figure>
      <p>Body continuation after the spread.</p>
    </body></html>"#
    );

    let doc = prepare_document(&html_ltr, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    // p1 = intro, p2 = verso half of spread, p3 = recto half of spread, p4 = continuation
    assert!(
        tree.pages.len() >= 4,
        "expected >= 4 pages for intro + verso/recto spread + continuation, got {}",
        tree.pages.len()
    );
    let has_clip = |p: usize| {
        tree.pages[p]
            .items
            .iter()
            .any(|it| matches!(it.item, DrawItem::ClipPush { .. }))
    };
    assert!(
        has_clip(1),
        "verso page (p.2) must have spine clip for spread"
    );
    assert!(
        has_clip(2),
        "recto page (p.3) must have spine clip for spread"
    );
    let pdf_ltr = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let _ = rasterize_page(&pdf_ltr, 1, 0.5);
    let _ = rasterize_page(&pdf_ltr, 2, 0.5);

    // Vertical-rl (right-to-left) spread figure
    let html_rtl = format!(
        r#"<!doctype html><html lang="ja"><head><style>
      @page {{ size: A5; margin: 15mm; }}
      body {{ writing-mode: vertical-rl; }}
    </style></head><body>
      <p>縦組の最初のページ。</p>
      <figure data-spread-span="both">
        {svg}
        <figcaption>見開き図版（縦組）</figcaption>
      </figure>
      <p>見開き後の本文。</p>
    </body></html>"#
    );
    let doc_rtl = prepare_document(&html_rtl, &[]);
    let tree_rtl = paginate_document(&doc_rtl, &fonts).unwrap();
    assert!(tree_rtl.pages.len() >= 4);
    let pdf_rtl = render_pdf(&tree_rtl, &fonts, &PdfOptions::default()).unwrap();
    assert!(pdf_rtl.starts_with(b"%PDF-"));
}

#[test]
fn p3_book_structure_analysis_and_running_header_fit() {
    let fonts = load_test_fonts();
    let html = r#"<!doctype html><html lang="en"><head><style>
      @page {
        size: 120mm 160mm;
        margin: 18mm 14mm;
        @top-center {
          content: string(chap);
          font-size: 10pt;
          -sorane-running-fit: shrink;
        }
        @bottom-center {
          content: string(chap);
          font-size: 10pt;
          text-overflow: ellipsis;
        }
      }
      h1 {
        string-set: chap content();
        break-before: right;
        font-size: 14pt;
      }
      p { font-size: 10pt; }
    </style></head><body>
      <h1>Chapter One: An Extraordinarily Long Commercial Publishing Running Header Title That Exceeds Margin Box Width</h1>
      <p>Single short paragraph on chapter one.</p>
      <h1>Chapter Two: Second Recto Chapter</h1>
      <p>Body text in chapter two.</p>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    // 1. Book structure plan (16-page signature)
    let plan = tree.analyze_book_structure(16);
    assert_eq!(plan.signature_pages, 16);
    assert_eq!(plan.total_pages, tree.pages.len());
    assert_eq!(plan.padded_pages % 16, 0);
    assert_eq!(
        plan.padding_pages_needed,
        plan.padded_pages - plan.total_pages
    );
    assert_eq!(plan.chapters.len(), 2);
    assert!(plan.chapters[0].starts_on_recto);
    assert!(plan.chapters[1].starts_on_recto);
    assert!(
        !plan.blank_pages.is_empty(),
        "break-before: right after odd chapter should create a blank verso page"
    );
    assert!(
        !plan.short_page_warnings.is_empty(),
        "1-paragraph chapter ending should emit a short-page warning"
    );

    // 2. Verify running header shrink (@top-center) and ellipsis (@bottom-center)
    let mut saw_shrunk = false;
    let mut saw_ellipsis = false;
    for page in &tree.pages {
        for tagged in &page.items {
            if let DrawItem::TextRun {
                text, font_size_pt, ..
            } = &tagged.item
                && tagged.tag == SemanticTag::Artifact
                && text.contains("Chapter One")
            {
                if *font_size_pt < 9.5 {
                    saw_shrunk = true;
                }
                if text.ends_with('…') {
                    saw_ellipsis = true;
                }
            }
        }
    }
    assert!(
        saw_shrunk,
        "expected @top-center running header to auto-shrink below 10pt"
    );
    assert!(
        saw_ellipsis,
        "expected @bottom-center running header to truncate with '…'"
    );
}

// ============================================================================
// P4: Japanese Gojuon index auto-grouping & reading normalization
// ============================================================================

#[test]
fn p4_japanese_index_gojuon_sorting_and_auto_group_headings() {
    // Unit-level verification of JIS X 4061 normalization & Gojuon bucket labels
    assert_eq!(ja_gojuon_group_heading("アーク").1, "あ");
    assert_eq!(ja_gojuon_group_heading("カー").1, "か");
    assert_eq!(ja_gojuon_group_heading("はがき").1, "は");
    assert_eq!(ja_gojuon_group_heading("バインダー").1, "は");
    assert_eq!(ja_gojuon_group_heading("パソコン").1, "は");
    assert_eq!(ja_gojuon_group_heading("PDF/X-6").1, "英数・記号");

    // Seion < Dakuten < Handakuten
    assert!(normalize_ja_gojuon_key("は") < normalize_ja_gojuon_key("ば"));
    assert!(normalize_ja_gojuon_key("ば") < normalize_ja_gojuon_key("ぱ"));
    // Prolonged sound mark 'ー' expands to preceding vowel ('カー' -> 'かあ')
    assert_eq!(
        normalize_ja_gojuon_key("カー"),
        normalize_ja_gojuon_key("かあ")
    );

    let fonts = load_test_fonts();
    let html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 15mm; }
      body { font-size: 10pt; }
    </style></head><body>
      <h1>本文</h1>
      <p>
        <span data-index="パソコン">パソコン</span>、
        <span data-index="バインダー">バインダー</span>、
        <span data-index="はがき">はがき</span>、
        <span data-index="アーク">アーク</span>、
        <span data-index="ラーメン">ラーメン</span>、
        <span data-index="PDF/X-6">PDF/X-6</span>。
      </p>
      <div role="doc-index"></div>
    </body></html>"#;

    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();

    let mut headings: Vec<String> = Vec::new();
    for page in &tree.pages {
        for tagged in &page.items {
            if let DrawItem::TextRun { text, .. } = &tagged.item
                && tagged.tag == SemanticTag::Heading(3)
            {
                headings.push(text.trim().to_owned());
            }
        }
    }
    assert_eq!(
        headings,
        vec!["あ", "は", "ら", "英数・記号"],
        "expected automatic Gojuon H3 group headings in JIS X 4061 order"
    );

    // Check JIS X 4061 Gojuon order inside the index section (after "あ" group heading):
    // バインダー (はいんたあ) < はがき (はかき) < パソコン (はそこん)
    let index_runs: Vec<&str> = tree
        .pages
        .iter()
        .flat_map(|p| p.items.iter())
        .filter_map(|it| match &it.item {
            DrawItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let idx_h_pos = index_runs
        .iter()
        .rposition(|t| t.trim() == "は")
        .expect("は group heading in index");
    let ha_tail = index_runs[idx_h_pos..].join("\n");
    let pos_ba = ha_tail.find("バインダー").expect("バインダー in index");
    let pos_ha = ha_tail.find("はがき").expect("はがき in index");
    let pos_pa = ha_tail.find("パソコン").expect("パソコン in index");
    assert!(
        pos_ba < pos_ha && pos_ha < pos_pa,
        "expected JIS X 4061 order バインダー < はがき < パソコン, got positions ({pos_ba}, {pos_ha}, {pos_pa})"
    );

    // Opt-out via data-index-group="none"
    let html_none = html.replace(
        r#"role="doc-index""#,
        r#"role="doc-index" data-index-group="none""#,
    );
    let doc_none = prepare_document(&html_none, &[]);
    let tree_none = paginate_document(&doc_none, &fonts).unwrap();
    let has_h3 = tree_none.pages.iter().any(|p| {
        p.items.iter().any(|it| {
            it.tag == SemanticTag::Heading(3) && matches!(it.item, DrawItem::TextRun { .. })
        })
    });
    assert!(
        !has_h3,
        "data-index-group='none' must suppress Gojuon group headings"
    );
}

// ============================================================================
// P5: Visual revision diff & redline proof PDF
// ============================================================================

#[test]
fn p5_diff_detects_visual_revisions_without_reclassifying_small_movements() {
    let fonts = load_test_fonts();
    let layout = |style: &str| {
        let html = format!(
            "<html lang='ja'><style>@page {{size:A5; margin:15mm}}p {{font-size:11pt;color:#243448}}{style}</style><p>確認期限は三十日以内とする。</p></html>"
        );
        paginate_document(&prepare_document(&html, &[]), &fonts).unwrap()
    };
    let base = layout("");
    for css in [
        "p{color:#dd2519}",
        "p{text-decoration:underline}",
        "p{letter-spacing:1.5pt}",
        "@page{size:A4}",
        "p{background-color:#eeeeee}",
    ] {
        let revised = layout(css);
        for (before, after) in [(&base, &revised), (&revised, &base)] {
            let report = diff_fragment_trees(before, after);
            assert!(!report.identical, "{css}");
            assert_eq!(report.changed_pages, [1], "{css}");
            assert!(report.pages[0].modified > 0, "{css}");
            assert!(
                report
                    .changes
                    .iter()
                    .all(|c| c.rect.w > 0.0 && c.rect.h > 0.0),
                "{css}"
            );
        }
    }
    for (distance, expected) in [(0.0, 0), (1.0, 0), (2.0, 0), (3.0, 1)] {
        let mut revised = base.clone();
        for tagged in &mut revised.pages[0].items {
            if let DrawItem::TextRun { x, .. } = &mut tagged.item {
                *x += distance;
            }
        }
        let report = diff_fragment_trees(&base, &revised);
        assert_eq!(report.pages[0].moved, expected, "{distance}pt");
        assert_eq!(report.identical, expected == 0, "{distance}pt");
        assert_eq!(report.pages[0].modified, 0);
    }
}

#[test]
fn p5_visual_revision_diff_and_redline_proof_pdf() {
    let fonts = load_test_fonts();
    let html_v1 = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 15mm; }
      body { font-size: 10pt; }
    </style></head><body>
      <h1>First Edition</h1>
      <p>Unchanged opening paragraph.</p>
      <p>Paragraph that will be revised in second proof.</p>
      <p>Paragraph to be deleted.</p>
    </body></html>"#;

    let html_v2 = r#"<!doctype html><html lang="en"><head><style>
      @page { size: A5; margin: 15mm; }
      body { font-size: 10pt; }
    </style></head><body>
      <h1>First Edition</h1>
      <p>Unchanged opening paragraph.</p>
      <p>Paragraph that HAS BEEN revised in second proof.</p>
      <p>Brand new paragraph inserted here.</p>
    </body></html>"#;

    let tree_v1 = paginate_document(&prepare_document(html_v1, &[]), &fonts).unwrap();
    let tree_v2 = paginate_document(&prepare_document(html_v2, &[]), &fonts).unwrap();

    // Identical comparison
    let same = diff_fragment_trees(&tree_v1, &tree_v1);
    assert!(same.identical);
    assert!(same.changed_pages.is_empty());

    // Modified comparison + redline proof tree
    let (proof_tree, report) = build_revision_proof_tree(&tree_v1, &tree_v2);
    assert!(!report.identical);
    assert_eq!(report.changed_pages, vec![1]);
    assert!(
        report
            .changes
            .iter()
            .any(|c| matches!(c.kind, DiffChangeKind::Modified | DiffChangeKind::Added)),
        "expected Modified or Added changes, got: {:?}",
        report.changes
    );
    assert!(
        proof_tree.pages[0].items.len() > tree_v2.pages[0].items.len(),
        "redline proof tree must overlay highlight rectangles and change bars"
    );

    let pdf_1 = render_pdf(&proof_tree, &fonts, &PdfOptions::default()).unwrap();
    let pdf_2 = render_pdf(&proof_tree, &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf_1, pdf_2, "revision proof PDF must be deterministic");
    let _ = rasterize_page(&pdf_1, 0, 0.5);
}

// ============================================================================
// P6: OpenType COLR v0/v1 color fonts & PdfStandard::PdfX6 (ISO 15930-9:2020)
// ============================================================================

#[test]
fn p6_colr_v0_cpal_synthetic_font_renders_multicolor_vectors() {
    let base_bytes = fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").unwrap();
    let mut probe = FontBundle::new();
    let probe_fid = probe
        .add_font(FontRole::Regular, base_bytes.clone(), 0)
        .unwrap();
    let gid_a = probe.shape_run(probe_fid, "A", 12.0).glyphs[0].glyph_id as u16;
    let gid_o = probe.shape_run(probe_fid, "O", 12.0).glyphs[0].glyph_id as u16;

    let colr_ttf = inject_colr_v0_cpal_tables(&base_bytes, gid_a, gid_a, gid_o);
    let mut fonts = FontBundle::new();
    let fid = fonts.add_font(FontRole::Regular, colr_ttf, 0).unwrap();
    assert!(
        fonts.has_colr_table(fid),
        "synthetic font must expose COLR table"
    );

    let cmds = fonts
        .extract_colr_glyph_commands(fid, u32::from(gid_a), 48.0, [0, 0, 0, 255], &[])
        .expect("COLR glyph 'A' must produce color paint commands");
    assert!(
        cmds.len() >= 2,
        "expected >= 2 COLR paint commands (red + blue layers), got {}",
        cmds.len()
    );

    let html = r#"<!doctype html><html lang="en"><head><style>
      @page { size: 60mm 60mm; margin: 10mm; }
      p { font-size: 48pt; margin: 0; }
    </style></head><body><p>A</p></body></html>"#;
    let doc = prepare_document(html, &[]);
    let tree = paginate_document(&doc, &fonts).unwrap();
    let pdf_1 = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    let pdf_2 = render_pdf(&tree, &fonts, &PdfOptions::default()).unwrap();
    assert_eq!(pdf_1, pdf_2, "COLR vector PDF output must be deterministic");

    let pix = rasterize_page(&pdf_1, 0, 2.0);
    let red_pixels = pix
        .data()
        .iter()
        .filter(|px| px.r > 180 && px.g < 60 && px.b < 60)
        .count();
    let blue_pixels = pix
        .data()
        .iter()
        .filter(|px| px.b > 180 && px.r < 60 && px.g < 60)
        .count();
    assert!(
        red_pixels > 20 && blue_pixels > 20,
        "expected both red ({red_pixels}) and blue ({blue_pixels}) COLR layers in rasterized PDF"
    );
}

#[test]
fn p6_pdfx6_iso_15930_9_strict_conformance_icc_v4_and_determinism() {
    let fonts = load_test_fonts();
    let icc_v43 = make_minimal_cmyk_icc(4, 3);

    let html = r#"<!doctype html><html lang="ja"><head><style>
      @page { size: A5; margin: 15mm; bleed: 3mm; marks: japanese; }
      h1 { color: device-cmyk(0.9, 0.2, 0.0, 0.0); font-size: 16pt; }
      p { color: #000000; font-size: 10pt; }
    </style></head><body>
      <h1>PDF/X-6 (ISO 15930-9:2020) 商業印刷検証</h1>
      <p>PDF 2.0 + ICC v4.3 CMYK OutputIntent の厳格準拠テスト。</p>
    </body></html>"#;

    let opts = PdfOptions {
        title: Some("PDF/X-6 Test".to_owned()),
        lang: Some("ja".to_owned()),
        tagged: true,
        standard: PdfStandard::PdfX6,
        enable_links: false,
        cmyk_profile: Some(icc_v43),
        output_intent_name: Some("Japan Color 2011 Coated".to_owned()),
    };
    let meta = PdfMetadata::new()
        .with_author("Commercial Press")
        .with_document_id("pdfx6-001");
    let prepress = PrepressOptions::new()
        .with_color_bars(true)
        .with_page_info(true);

    let (_tree_1, pdf_1) =
        render_html_to_pdf_with_prepress(html, &[], &fonts, &opts, &meta, &prepress)
            .expect("PDF/X-6 render 1");
    let (_tree_2, pdf_2) =
        render_html_to_pdf_with_prepress(html, &[], &fonts, &opts, &meta, &prepress)
            .expect("PDF/X-6 render 2");
    assert_eq!(
        pdf_1, pdf_2,
        "PDF/X-6 output must be byte-for-byte deterministic"
    );
    assert!(
        pdf_1.starts_with(b"%PDF-2.0"),
        "PDF/X-6 must emit %PDF-2.0 header"
    );
    assert!(pdf_contains(&pdf_1, b"PDF/X-6"));
    assert!(pdf_contains(&pdf_1, b"/GTS_PDFX"));

    let findings = audit_pdfx6_bytes(&pdf_1);
    assert!(
        findings.is_empty(),
        "PDF/X-6 strict audit should have 0 errors, got: {findings:?}"
    );

    // ICC v5.0 must be rejected for PDF/X-6 (max ICC 4.4)
    let bad_opts = PdfOptions {
        cmyk_profile: Some(make_minimal_cmyk_icc(5, 0)),
        ..opts
    };
    let err = render_html_to_pdf_with_prepress(html, &[], &fonts, &bad_opts, &meta, &prepress)
        .expect_err("PDF/X-6 must reject ICC major version > 4");
    assert!(
        err.to_string().contains("ICC") || err.to_string().contains("4.4"),
        "unexpected error message: {err}"
    );
}
