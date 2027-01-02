// SPDX-License-Identifier: MIT OR Apache-2.0

//! WOFF1 / WOFF2 decompression, TTC header bounds validation, and SFNT container inspection.

use std::collections::HashSet;

use skrifa::raw::{FileRef, TableProvider as _};

use crate::TypesetError;

use super::types::{FontRole, MAX_FONT_DATA_BYTES};

/// Maximum faces permitted in a single TTC/OTC font collection.
const MAX_COLLECTION_FACES: u32 = 256;
/// Maximum OpenType tables permitted in a WOFF1 container.
const MAX_WOFF1_TABLES: usize = 512;

pub(super) fn decode_font_container(bytes: Vec<u8>) -> Result<Vec<u8>, TypesetError> {
    decode_font_container_bounded(bytes, MAX_FONT_DATA_BYTES)
}

pub(super) fn validate_woff1_directory(
    bytes: &[u8],
    max_output_bytes: usize,
) -> Result<usize, TypesetError> {
    // WOFF1 header is 44 bytes:
    // [0..4] signature "wOFF", [12..14] numTables, [16..20] totalSfntSize.
    if bytes.len() < 44 {
        return Err(TypesetError::FontLoad("truncated WOFF header".to_owned()));
    }
    let total_sfnt_size = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
    if total_sfnt_size == 0 || total_sfnt_size > max_output_bytes {
        return Err(TypesetError::FontLoad(format!(
            "WOFF declared totalSfntSize ({total_sfnt_size}) exceeds limit"
        )));
    }
    let num_tables = usize::from(u16::from_be_bytes([bytes[12], bytes[13]]));
    if num_tables == 0 || num_tables > MAX_WOFF1_TABLES {
        return Err(TypesetError::FontLoad(format!(
            "invalid WOFF table count ({num_tables})"
        )));
    }
    let dir_end = 44usize
        .checked_add(num_tables.saturating_mul(20))
        .ok_or_else(|| TypesetError::FontLoad("WOFF table directory overflow".to_owned()))?;
    if dir_end > bytes.len() {
        return Err(TypesetError::FontLoad(
            "truncated WOFF table directory".to_owned(),
        ));
    }
    let mut sum_sfnt = 12usize
        .checked_add(num_tables.saturating_mul(16))
        .ok_or_else(|| TypesetError::FontLoad("WOFF SFNT size overflow".to_owned()))?;
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(num_tables);
    for idx in 0..num_tables {
        let base = 44 + idx * 20;
        let offset = u32::from_be_bytes([
            bytes[base + 4],
            bytes[base + 5],
            bytes[base + 6],
            bytes[base + 7],
        ]) as usize;
        let comp_len = u32::from_be_bytes([
            bytes[base + 8],
            bytes[base + 9],
            bytes[base + 10],
            bytes[base + 11],
        ]) as usize;
        let orig_len = u32::from_be_bytes([
            bytes[base + 12],
            bytes[base + 13],
            bytes[base + 14],
            bytes[base + 15],
        ]) as usize;
        if comp_len > orig_len || orig_len > max_output_bytes {
            return Err(TypesetError::FontLoad(
                "invalid WOFF table lengths (exceeds limit)".to_owned(),
            ));
        }
        let end = offset
            .checked_add(comp_len)
            .ok_or_else(|| TypesetError::FontLoad("WOFF table offset overflow".to_owned()))?;
        if offset < dir_end || end > bytes.len() {
            return Err(TypesetError::FontLoad(
                "WOFF table slice out of bounds".to_owned(),
            ));
        }
        let padded_orig = orig_len
            .checked_add((4 - (orig_len % 4)) % 4)
            .ok_or_else(|| TypesetError::FontLoad("WOFF table origLength overflow".to_owned()))?;
        sum_sfnt = sum_sfnt
            .checked_add(padded_orig)
            .ok_or_else(|| TypesetError::FontLoad("WOFF total SFNT size overflow".to_owned()))?;
        if sum_sfnt > max_output_bytes {
            return Err(TypesetError::FontLoad(format!(
                "WOFF table directory uncompressed size ({sum_sfnt}) exceeds limit"
            )));
        }
        if comp_len > 0 {
            ranges.push((offset, end));
        }
    }
    if sum_sfnt != total_sfnt_size {
        return Err(TypesetError::FontLoad(format!(
            "WOFF totalSfntSize mismatch (header={total_sfnt_size}, directory={sum_sfnt})"
        )));
    }
    ranges.sort_unstable_by_key(|&(start, end)| (start, end));
    for win in ranges.windows(2) {
        if win[0].1 > win[1].0 {
            return Err(TypesetError::FontLoad(
                "WOFF table directory contains overlapping table ranges".to_owned(),
            ));
        }
    }
    Ok(sum_sfnt)
}

pub(super) fn decode_font_container_bounded(
    bytes: Vec<u8>,
    max_output_bytes: usize,
) -> Result<Vec<u8>, TypesetError> {
    if bytes.len() > max_output_bytes {
        return Err(TypesetError::FontLoad(format!(
            "font payload exceeds {max_output_bytes} byte limit"
        )));
    }
    if bytes.starts_with(b"wOFF") {
        let expected_sfnt = validate_woff1_directory(&bytes, max_output_bytes)?;
        let mut remaining_budget = max_output_bytes;
        let decoded = wuff::decompress_woff1_with_custom_z(&bytes, &mut |compressed: &[u8],
                                                                         size_hint: usize|
         -> Result<
            Vec<u8>,
            Box<dyn std::error::Error>,
        > {
            let limit = size_hint.min(remaining_budget);
            let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(compressed, limit)
                .map_err(|e| format!("WOFF1 zlib decompression error: {e:?}"))?;
            if out.len() > remaining_budget {
                return Err("WOFF1 decompressed table exceeds budget".into());
            }
            remaining_budget -= out.len();
            Ok(out)
        })
        .map_err(|e| TypesetError::FontLoad(format!("invalid WOFF font: {e:?}")))?;
        if decoded.len() > max_output_bytes || decoded.len() > expected_sfnt.saturating_add(64) {
            return Err(TypesetError::FontLoad(
                "decompressed WOFF font exceeds limit".to_owned(),
            ));
        }
        Ok(decoded)
    } else if bytes.starts_with(b"wOF2") {
        // WOFF2 header is 48 bytes; bytes[16..20] holds big-endian u32 totalSfntSize.
        if bytes.len() < 48 {
            return Err(TypesetError::FontLoad("truncated WOFF2 header".to_owned()));
        }
        let total_sfnt_size =
            u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        if total_sfnt_size == 0 || total_sfnt_size > max_output_bytes {
            return Err(TypesetError::FontLoad(format!(
                "WOFF2 declared totalSfntSize ({total_sfnt_size}) exceeds limit"
            )));
        }
        let decoded = wuff::decompress_woff2(&bytes)
            .map_err(|e| TypesetError::FontLoad(format!("invalid WOFF2 font: {e:?}")))?;
        if decoded.len() > max_output_bytes {
            return Err(TypesetError::FontLoad(
                "decompressed WOFF2 font exceeds limit".to_owned(),
            ));
        }
        Ok(decoded)
    } else {
        Ok(bytes)
    }
}

pub(super) fn validate_ttc_header_bounds(bytes: &[u8]) -> Result<u32, TypesetError> {
    if !bytes.starts_with(b"ttcf") {
        return Ok(1);
    }
    if bytes.len() < 12 {
        return Err(TypesetError::FontLoad(
            "truncated font collection header".to_owned(),
        ));
    }
    let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if count == 0 || count > MAX_COLLECTION_FACES {
        return Err(TypesetError::FontLoad(format!(
            "font collection face count ({count}) exceeds limit ({MAX_COLLECTION_FACES})"
        )));
    }
    let table_end = 12usize
        .checked_add((count as usize).saturating_mul(4))
        .ok_or_else(|| {
            TypesetError::FontLoad("font collection offset table overflow".to_owned())
        })?;
    if table_end > bytes.len() {
        return Err(TypesetError::FontLoad(
            "truncated font collection offset table".to_owned(),
        ));
    }
    let mut seen_offsets: HashSet<u32> = HashSet::with_capacity(count as usize);
    for idx in 0..(count as usize) {
        let base = 12 + idx * 4;
        let off = u32::from_be_bytes([
            bytes[base],
            bytes[base + 1],
            bytes[base + 2],
            bytes[base + 3],
        ]);
        if (off as usize) >= bytes.len() || !seen_offsets.insert(off) {
            return Err(TypesetError::FontLoad(
                "font collection contains invalid or aliased face offsets".to_owned(),
            ));
        }
    }
    Ok(count)
}

pub(super) fn container_has_opentype_table(bytes: &[u8], tag: [u8; 4]) -> bool {
    let tag = skrifa::Tag::new(&tag);
    match FileRef::new(bytes) {
        Ok(FileRef::Font(f)) => f.data_for_tag(tag).is_some(),
        Ok(FileRef::Collection(ttc)) => {
            let count = ttc.len().min(MAX_COLLECTION_FACES);
            (0..count).any(|idx| {
                ttc.get(idx)
                    .ok()
                    .is_some_and(|f| f.data_for_tag(tag).is_some())
            })
        }
        Err(_) => false,
    }
}

pub(super) fn infer_role_for_named_font(norm: &str, eff_weight: u16, italic: bool) -> FontRole {
    if norm.contains("mono") || norm.contains("code") {
        FontRole::Mono
    } else if eff_weight >= 600 && italic {
        FontRole::BoldItalic
    } else if eff_weight >= 600 {
        FontRole::Bold
    } else if italic {
        FontRole::Italic
    } else {
        FontRole::Regular
    }
}

pub(super) fn collection_face_count(bytes: &[u8]) -> Result<u32, TypesetError> {
    let _ = validate_ttc_header_bounds(bytes)?;
    match FileRef::new(bytes)
        .map_err(|e| TypesetError::FontLoad(format!("invalid font file: {e}")))?
    {
        FileRef::Font(_) => Ok(1),
        FileRef::Collection(ttc) => {
            let count = ttc.len();
            if count == 0 || count > MAX_COLLECTION_FACES {
                return Err(TypesetError::FontLoad(format!(
                    "font collection face count ({count}) out of allowed range"
                )));
            }
            Ok(count)
        }
    }
}

#[cfg(test)]
mod woff_tests {
    use super::super::FontBundle;
    use super::*;
    use crate::css::parse_stylesheet;
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

    const MINIMAL_WOFF2_B64: &str = "d09GMgABAAAAAACgAAkAAAAAAYgAAABeAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACTKAAE2AiQDBMsEBCAFJAcgG+kA+B8JdgzlGyZl/CEOI/7ndm9/ZSAIS0ZrsBt6lT7z3ODQoyDxgEqDL97/ZIosvgoABA5ElODQXWga7OyCAPCe+qkPAACyGgCEujelkwUIQvKYSvoQE484z6YKCg==";

    fn pack_sfnt_to_woff1_uncompressed(sfnt: &[u8]) -> Vec<u8> {
        let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]);
        let flavor = &sfnt[0..4];
        let dir_end = 12 + usize::from(num_tables) * 16;

        let mut tables = Vec::with_capacity(usize::from(num_tables));
        let mut total_sfnt_size = dir_end;
        for i in 0..usize::from(num_tables) {
            let rec = &sfnt[12 + i * 16..12 + (i + 1) * 16];
            let tag = &rec[0..4];
            let checksum = &rec[4..8];
            let offset = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]) as usize;
            let length = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]) as usize;
            let data = &sfnt[offset..offset + length];
            let padded_len = (length + 3) & !3;
            total_sfnt_size += padded_len;
            tables.push((tag, checksum, data, padded_len));
        }

        let woff_dir_start = 44usize;
        let mut data_offset = woff_dir_start + usize::from(num_tables) * 20;
        let total_len = data_offset + tables.iter().map(|t| t.3).sum::<usize>();

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"wOFF");
        out.extend_from_slice(flavor);
        out.extend_from_slice(&(total_len as u32).to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // reserved
        out.extend_from_slice(&(total_sfnt_size as u32).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // majorVersion
        out.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
        out.extend_from_slice(&[0u8; 20]); // metaOffset..privLength

        for &(tag, checksum, data, padded_len) in &tables {
            out.extend_from_slice(tag);
            out.extend_from_slice(&(data_offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes()); // compLength == origLength
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(checksum);
            data_offset += padded_len;
        }
        for &(_, _, data, padded_len) in &tables {
            out.extend_from_slice(data);
            out.resize(out.len() + (padded_len - data.len()), 0);
        }
        out
    }

    #[test]
    fn add_font_and_font_face_support_woff2_and_woff1() {
        let woff2_bytes = BASE64_STANDARD.decode(MINIMAL_WOFF2_B64).unwrap();
        let mut bundle = FontBundle::new();
        let id = bundle
            .add_font(FontRole::Regular, woff2_bytes, 0)
            .expect("WOFF2 font should decode and register");
        let entry = &bundle.faces()[id.0];
        assert_eq!(entry.units_per_em, 1000.0);
        assert!(entry.open_type_families.contains(&"testwoff2".to_owned()));

        // Re-wrap the decoded SFNT into WOFF1 and verify FontBundle decodes it identically.
        let woff1_bytes = pack_sfnt_to_woff1_uncompressed(&entry.data);
        let id1 = bundle
            .add_font(FontRole::Bold, woff1_bytes, 0)
            .expect("WOFF1 font should decode and register");
        assert_eq!(bundle.faces()[id1.0].units_per_em, 1000.0);
        assert!(
            bundle.faces()[id1.0]
                .open_type_families
                .contains(&"testwoff2".to_owned())
        );

        // Verify @font-face data:font/woff2;base64,... works through with_stylesheet_font_faces.
        let css = format!(
            "@font-face {{ font-family: \"EmbeddedWoff2\"; font-weight: 700; src: url(\"data:font/woff2;base64,{MINIMAL_WOFF2_B64}\") format(\"woff2\"); }}"
        );
        let sheet = parse_stylesheet(&css);
        let augmented = FontBundle::new().with_stylesheet_font_faces(&sheet);
        assert_eq!(augmented.len(), 1);
        assert_eq!(
            augmented.faces()[0].family.as_deref(),
            Some("embeddedwoff2")
        );
        assert_eq!(augmented.faces()[0].weight, 700);
    }

    #[test]
    fn invalid_woff_and_woff2_return_font_load_error() {
        let mut bundle = FontBundle::new();
        let err1 = bundle
            .add_font(FontRole::Regular, b"wOFFbad".to_vec(), 0)
            .unwrap_err();
        assert!(matches!(err1, TypesetError::FontLoad(_)));

        let err2 = bundle
            .add_font(FontRole::Regular, b"wOF2bad".to_vec(), 0)
            .unwrap_err();
        assert!(matches!(err2, TypesetError::FontLoad(_)));
    }
}
