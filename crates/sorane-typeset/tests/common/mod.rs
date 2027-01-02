// SPDX-License-Identifier: MIT OR Apache-2.0

//! Shared helpers for `sorane-typeset` integration test harnesses.

#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use hayro::{
    RenderSettings,
    hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf,
    render,
    vello_cpu::{Pixmap, color::palette::css::WHITE},
};
use sorane_typeset::{
    font::{FontBundle, FontRole},
    layout::{DrawItem, PageFragment},
};

/// Resolve the test font root directory (`SORANE_TYPESET_TEST_FONTS` or `/usr/share/fonts`).
pub fn test_fonts_root() -> PathBuf {
    std::env::var_os("SORANE_TYPESET_TEST_FONTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/share/fonts"))
}

/// Load the standard 4-role test font bundle (`Regular`, `Bold`, `Mono`, `CjkFallback`).
pub fn load_standard_fonts() -> FontBundle {
    let root = test_fonts_root();
    let mut bundle = FontBundle::new();
    for (role, rel) in [
        (FontRole::Regular, "truetype/dejavu/DejaVuSans.ttf"),
        (FontRole::Bold, "truetype/dejavu/DejaVuSans-Bold.ttf"),
        (FontRole::Mono, "truetype/dejavu/DejaVuSansMono.ttf"),
        (FontRole::CjkFallback, "opentype/ipafont-gothic/ipag.ttf"),
    ] {
        let path = root.join(rel);
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("failed reading font {}: {e}", path.display()));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

/// Load the 6-role test font bundle including `Italic` and `BoldItalic`.
pub fn load_full_fonts() -> FontBundle {
    let root = test_fonts_root();
    let mut bundle = FontBundle::new();
    for (role, rel) in [
        (FontRole::Regular, "truetype/dejavu/DejaVuSans.ttf"),
        (FontRole::Bold, "truetype/dejavu/DejaVuSans-Bold.ttf"),
        (
            FontRole::Italic,
            "truetype/dejavu/DejaVuSansMono-Oblique.ttf",
        ),
        (
            FontRole::BoldItalic,
            "truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
        ),
        (FontRole::Mono, "truetype/dejavu/DejaVuSansMono.ttf"),
        (FontRole::CjkFallback, "opentype/ipafont-gothic/ipag.ttf"),
    ] {
        let path = root.join(rel);
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("failed reading font {}: {e}", path.display()));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

/// Load the 4-role standard font bundle plus optional named `DejaVu Serif`.
pub fn load_standard_fonts_with_serif() -> FontBundle {
    let mut bundle = load_standard_fonts();
    let serif_path = test_fonts_root().join("truetype/dejavu/DejaVuSerif.ttf");
    if let Ok(serif) = fs::read(serif_path) {
        bundle
            .add_named_font("DejaVu Serif", 400, false, serif, 0)
            .unwrap();
    }
    bundle
}

/// Load the 3-role minimal test font bundle (`Regular`, `Bold`, `CjkFallback`).
pub fn load_basic_fonts() -> FontBundle {
    let root = test_fonts_root();
    let mut bundle = FontBundle::new();
    for (role, rel) in [
        (FontRole::Regular, "truetype/dejavu/DejaVuSans.ttf"),
        (FontRole::Bold, "truetype/dejavu/DejaVuSans-Bold.ttf"),
        (FontRole::CjkFallback, "opentype/ipafont-gothic/ipag.ttf"),
    ] {
        let path = root.join(rel);
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("failed reading font {}: {e}", path.display()));
        bundle.add_font(role, bytes, 0).unwrap();
    }
    bundle
}

/// Load a Japanese-only `FontRole::Regular` bundle from the first available system font.
pub fn load_ja_regular_fonts() -> FontBundle {
    let mut bundle = FontBundle::new();
    let candidates = [
        "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        "/usr/share/fonts/opentype/ipafont-mincho/ipam.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = fs::read(path)
            && bundle.add_font(FontRole::Regular, bytes, 0).is_ok()
        {
            return bundle;
        }
    }
    panic!("no Japanese font installed in test environment");
}

/// Resolve a fixture path under `tests/fixtures/typesetting/<name>`.
pub fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/typesetting")
        .join(name)
}

/// Concatenate all `DrawItem::TextRun` strings on a single [`PageFragment`].
pub fn page_all_text(page: &PageFragment) -> String {
    page.items
        .iter()
        .filter_map(|ti| match &ti.item {
            DrawItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Return whether raw PDF bytes contain the given byte sequence.
pub fn pdf_contains(bytes: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle)
}

/// Count non-white pixels (`r < 250 || g < 250 || b < 250`) in a rasterized [`Pixmap`].
pub fn count_non_white_pixels(pixmap: &Pixmap) -> usize {
    pixmap
        .data()
        .iter()
        .filter(|px| px.r < 250 || px.g < 250 || px.b < 250)
        .count()
}

/// Rasterize one page of a PDF at `scale` using `hayro`.
pub fn rasterize_page(pdf_bytes: &[u8], page_index: usize, scale: f32) -> Pixmap {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let pages = pdf.pages();
    let cache = hayro::RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = hayro::PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    render(&pages[page_index], &cache, &interp, &rs, &ps)
}

/// Rasterize one page of a PDF at `scale` and return its non-white pixel count.
pub fn count_pdf_page_non_white_pixels(pdf_bytes: &[u8], page_index: usize, scale: f32) -> usize {
    let pm = rasterize_page(pdf_bytes, page_index, scale);
    count_non_white_pixels(&pm)
}

/// Rasterize all pages of a PDF at `1.0x` and assert each contains visible content (`> 200` pixels).
pub fn rasterize_all_pages(pdf_bytes: &[u8]) {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec())).expect("hayro should parse PDF");
    let cache = hayro::RenderCache::new();
    let interp = InterpreterSettings::default();
    let rs = RenderSettings::default();
    let ps = hayro::PixmapSettings {
        x_scale: 1.0,
        y_scale: 1.0,
        bg_color: WHITE,
    };
    for (idx, page) in pdf.pages().iter().enumerate() {
        let pm = render(page, &cache, &interp, &rs, &ps);
        assert!(
            count_non_white_pixels(&pm) > 200,
            "page {} should contain visible rendered content",
            idx + 1
        );
    }
}

/// Construct a minimal valid 128-byte CMYK ICC header with customizable device class, PCS, and version.
pub fn make_minimal_cmyk_icc_custom(
    device_class: &[u8; 4],
    pcs: &[u8; 4],
    major: u8,
    minor_nibble: u8,
) -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = major;
    icc[9] = minor_nibble << 4;
    icc[12..16].copy_from_slice(device_class);
    icc[16..20].copy_from_slice(b"CMYK");
    icc[20..24].copy_from_slice(pcs);
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

/// Construct a minimal valid 128-byte v2.1 CMYK `prtr` ICC profile header (`XYZ ` PCS).
pub fn make_minimal_cmyk_icc() -> Vec<u8> {
    make_minimal_cmyk_icc_custom(b"prtr", b"XYZ ", 2, 1)
}

/// Standard IEEE 802.3 CRC-32 checksum used when building synthetic PNG test fixtures.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Adler-32 checksum used when building uncompressed zlib streams in synthetic PNG fixtures.
pub fn adler32(bytes: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

/// Append a length-prefixed, CRC-checked PNG chunk to `out`.
pub fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Replace or insert an OpenType SFNT table (`target_tag`) with `payload` and recompute directory checksums.
pub fn patch_sfnt_table(font: &[u8], target_tag: [u8; 4], payload: &[u8]) -> Vec<u8> {
    assert!(font.len() >= 12);
    let sfnt_ver = u32::from_be_bytes([font[0], font[1], font[2], font[3]]);
    let num_tables = u16::from_be_bytes([font[4], font[5]]) as usize;

    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag = [font[rec], font[rec + 1], font[rec + 2], font[rec + 3]];
        let offset =
            u32::from_be_bytes([font[rec + 8], font[rec + 9], font[rec + 10], font[rec + 11]])
                as usize;
        let length = u32::from_be_bytes([
            font[rec + 12],
            font[rec + 13],
            font[rec + 14],
            font[rec + 15],
        ]) as usize;
        tables.insert(tag, font[offset..offset + length].to_vec());
    }
    tables.insert(target_tag, payload.to_vec());

    let n = tables.len() as u16;
    let entry_selector = (15 - n.leading_zeros()) as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = n * 16 - search_range;

    let mut out = Vec::with_capacity(font.len() + payload.len() + 64);
    out.extend_from_slice(&sfnt_ver.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let dir_start = out.len();
    out.resize(dir_start + tables.len() * 16, 0);

    for (idx, (tag, data)) in tables.iter().enumerate() {
        let offset = out.len() as u32;
        let length = data.len() as u32;
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let mut checksum = 0u32;
        for &chunk in out[offset as usize..].as_chunks::<4>().0 {
            checksum = checksum.wrapping_add(u32::from_be_bytes(chunk));
        }
        let rec = dir_start + idx * 16;
        out[rec..rec + 4].copy_from_slice(tag);
        out[rec + 4..rec + 8].copy_from_slice(&checksum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&offset.to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&length.to_be_bytes());
    }
    out
}
