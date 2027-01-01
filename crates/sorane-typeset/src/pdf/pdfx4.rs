// SPDX-License-Identifier: MIT OR Apache-2.0

//! Strict ISO 15930-7 (PDF/X-4:2010) ICC validation, CMYK `/OutputIntents`, XMP metadata,
//! `/DeviceCMYK` normalization, and page transparency group incremental update writer.

use std::collections::BTreeMap;

use crate::{TypesetError, pdf::PdfMetadata, style::ProcessingStep};

/// Resolved PDF `/ExtGState` overprint operation applied to a Form XObject stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum EffectiveOverprint {
    /// No overprint `/ExtGState` needed.
    None,
    /// Non-stroking overprint (`/OP false /op true /OPM 1`).
    Fill,
    /// Stroking overprint (`/OP true /op false /OPM 1`).
    Stroke,
    /// Both stroking and non-stroking overprint (`/OP true /op true /OPM 1`).
    All,
}

impl EffectiveOverprint {
    fn gs_name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Fill => Some("GSopF"),
            Self::Stroke => Some("GSopS"),
            Self::All => Some("GSopA"),
        }
    }

    fn gs_dict_body(self) -> Option<&'static [u8]> {
        match self {
            Self::None => None,
            Self::Fill => Some(b"/Type /ExtGState /OP false /op true /OPM 1"),
            Self::Stroke => Some(b"/Type /ExtGState /OP true /op false /OPM 1"),
            Self::All => Some(b"/Type /ExtGState /OP true /op true /OPM 1"),
        }
    }
}

/// Metadata attached to a sentinel-tagged Form XObject for prepress post-processing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct PrepressFormTag {
    pub overprint: EffectiveOverprint,
    pub processing_step: Option<ProcessingStep>,
}

/// Parameters controlling strict PDF/X-4 (ISO 15930-7:2010) and PDF/X-6 (ISO 15930-9:2020) finalization.
pub(super) struct PdfX4Params<'a> {
    pub icc_bytes: &'a [u8],
    pub intent_name: &'a str,
    pub title: &'a str,
    pub metadata: &'a PdfMetadata,
    pub trapped: bool,
    pub is_pdfx6: bool,
}

/// Validate that `icc_bytes` is a well-formed 4-channel CMYK printer (`prtr`) ICC profile
/// conforming to ISO 15930-7 §6.2.2 (ICC <= 4.2) or ISO 15930-9 (PDF/X-6, ICC <= 4.4).
pub(super) fn validate_cmyk_output_profile_for_pdfx(
    icc_bytes: &[u8],
    is_pdfx6: bool,
) -> Result<(), TypesetError> {
    if icc_bytes.len() < 128 {
        return Err(TypesetError::PdfEncode(format!(
            "invalid CMYK ICC profile: length {} is smaller than 128-byte ICC header",
            icc_bytes.len()
        )));
    }
    let declared_size =
        u32::from_be_bytes([icc_bytes[0], icc_bytes[1], icc_bytes[2], icc_bytes[3]]) as usize;
    if declared_size < 128 || declared_size > icc_bytes.len() {
        return Err(TypesetError::PdfEncode(format!(
            "invalid CMYK ICC profile: declared header size {declared_size} does not match payload length {}",
            icc_bytes.len()
        )));
    }
    if &icc_bytes[36..40] != b"acsp" {
        return Err(TypesetError::PdfEncode(
            "invalid CMYK ICC profile: missing 'acsp' ICC header signature".to_owned(),
        ));
    }
    if &icc_bytes[16..20] != b"CMYK" {
        return Err(TypesetError::PdfEncode(format!(
            "invalid CMYK ICC profile: expected 'CMYK' color space, got {:?}",
            String::from_utf8_lossy(&icc_bytes[16..20])
        )));
    }
    if &icc_bytes[12..16] != b"prtr" {
        return Err(TypesetError::PdfEncode(format!(
            "PDF/X OutputIntent requires an output device ('prtr') ICC profile, got device class {:?}",
            String::from_utf8_lossy(&icc_bytes[12..16])
        )));
    }
    let major = icc_bytes[8];
    let minor = icc_bytes[9] >> 4;
    let max_minor = if is_pdfx6 { 4 } else { 2 };
    if major > 4 || (major == 4 && minor > max_minor) {
        let std_label = if is_pdfx6 {
            "PDF/X-6 (ISO 15930-9:2020)"
        } else {
            "PDF/X-4 (ISO 15930-7:2010)"
        };
        return Err(TypesetError::PdfEncode(format!(
            "{std_label} requires ICC profile version <= 4.{max_minor}, got {major}.{minor}"
        )));
    }
    Ok(())
}

/// Validate CMYK ICC output profile for PDF/X-4 (`<= 4.2`).
pub(super) fn validate_cmyk_output_profile(icc_bytes: &[u8]) -> Result<(), TypesetError> {
    validate_cmyk_output_profile_for_pdfx(icc_bytes, false)
}

fn escape_pdf_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if c.is_ascii_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\{:03o}", c as u8);
            }
            _ => out.push('?'),
        }
    }
    out
}

/// Encode a PDF string literal (ASCII literal when safe, UTF-16BE hex string with BOM when non-ASCII).
fn format_pdf_text_string(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
        format!("({})", escape_pdf_literal(s))
    } else {
        let mut hex = String::with_capacity(4 + s.len() * 4);
        hex.push_str("<FEFF");
        for unit in s.encode_utf16() {
            use std::fmt::Write as _;
            let _ = write!(hex, "{unit:04X}");
        }
        hex.push('>');
        hex
    }
}

pub(super) fn find_bytes_rpos(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

pub(super) fn parse_pdf_usize_after(slice: &[u8], key: &[u8]) -> Option<usize> {
    let pos = if key.is_empty() {
        0
    } else {
        slice
            .windows(key.len())
            .position(|w| w == key)
            .map(|p| p + key.len())?
    };
    let rest = &slice[pos..];
    let start = rest.iter().position(|b| !b.is_ascii_whitespace())?;
    let digits = &rest[start..];
    let end = digits
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

pub(super) fn extract_balanced_dict(data: &[u8], start_search: usize) -> Option<&[u8]> {
    let open = data
        .get(start_search..)?
        .windows(2)
        .position(|w| w == b"<<")
        .map(|p| start_search + p)?;
    let mut i = open + 2;
    let mut depth = 1usize;
    let mut in_string = 0usize;
    let mut in_hex_string = false;
    let mut escaped = false;
    while i < data.len() {
        let b = data[i];
        if in_string > 0 {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'(' {
                in_string += 1;
            } else if b == b')' {
                in_string -= 1;
            }
            i += 1;
            continue;
        }
        if in_hex_string {
            if b == b'>' {
                in_hex_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            in_string = 1;
            i += 1;
            continue;
        }
        if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
            depth += 1;
            i += 2;
            continue;
        }
        if b == b'<' {
            in_hex_string = true;
            i += 1;
            continue;
        }
        if i + 1 < data.len() && data[i] == b'>' && data[i + 1] == b'>' {
            depth -= 1;
            if depth == 0 {
                return Some(&data[open + 2..i]);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Parse all active object offsets from classic ASCII `xref` tables following `/Prev` chains.
pub(super) fn parse_xref_table_offsets(
    pdf: &[u8],
    start_xref_offset: usize,
) -> BTreeMap<usize, usize> {
    let mut offsets = BTreeMap::new();
    let mut visited = std::collections::BTreeSet::new();
    let mut current = start_xref_offset;
    while current < pdf.len() && visited.insert(current) {
        let Some(tail) = pdf.get(current..) else {
            break;
        };
        if !tail.starts_with(b"xref") {
            break;
        }
        let Some(tr_pos) = tail.windows(7).position(|w| w == b"trailer") else {
            break;
        };
        let Ok(xref_text) = std::str::from_utf8(&tail[..tr_pos]) else {
            break;
        };
        let mut lines = xref_text.lines();
        if lines.next().map(str::trim) != Some("xref") {
            break;
        }
        while let Some(header) = lines.next() {
            let h = header.trim();
            if h.is_empty() {
                continue;
            }
            let mut parts = h.split_ascii_whitespace();
            let (Some(first_s), Some(count_s)) = (parts.next(), parts.next()) else {
                continue;
            };
            let (Ok(first_obj), Ok(count)) = (first_s.parse::<usize>(), count_s.parse::<usize>())
            else {
                continue;
            };
            for i in 0..count {
                let Some(entry) = lines.next() else {
                    break;
                };
                let mut ep = entry.split_ascii_whitespace();
                let (Some(off_s), Some(_gen_s), Some(status)) = (ep.next(), ep.next(), ep.next())
                else {
                    continue;
                };
                if status == "n"
                    && let Some(obj_num) = first_obj.checked_add(i)
                    && let Ok(off) = off_s.parse::<usize>()
                {
                    offsets.entry(obj_num).or_insert(off);
                }
            }
        }
        let Some(tr_dict) = extract_balanced_dict(tail, tr_pos) else {
            break;
        };
        if let Some(prev) = parse_pdf_usize_after(tr_dict, b"/Prev") {
            current = prev;
        } else {
            break;
        }
    }
    offsets
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if first.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = s.last() {
        if last.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

/// Return the raw slice of an indirect object from its header through `endobj`.
pub(super) fn read_indirect_obj_slice<'a>(
    pdf: &'a [u8],
    offsets: &BTreeMap<usize, usize>,
    obj_num: usize,
) -> Option<&'a [u8]> {
    let off = *offsets.get(&obj_num)?;
    let tail = pdf.get(off..)?;
    let end = tail.windows(6).position(|w| w == b"endobj")?;
    Some(&tail[..end + 6])
}

pub(super) fn find_indirect_obj_dict<'a>(
    pdf: &'a [u8],
    offsets: &BTreeMap<usize, usize>,
    obj_num: usize,
) -> Option<&'a [u8]> {
    let needle = format!("{obj_num} 0 obj");
    let nb = needle.as_bytes();
    let off = *offsets.get(&obj_num)?;
    let end = off.checked_add(nb.len())?;
    if pdf.get(off..end) != Some(nb) {
        return None;
    }
    extract_balanced_dict(pdf, end)
}

fn find_pdf_dict_entry<'a>(dict_body: &'a [u8], target_key: &[u8]) -> Option<&'a [u8]> {
    let mut i = 0usize;
    while i < dict_body.len() {
        i = skip_pdf_ws(dict_body, i);
        if i >= dict_body.len() {
            break;
        }
        if dict_body[i] != b'/' {
            let next = skip_pdf_value(dict_body, i);
            i = if next > i { next } else { i + 1 };
            continue;
        }
        let k_start = i;
        let k_end = skip_pdf_value(dict_body, k_start);
        let v_start = skip_pdf_ws(dict_body, k_end);
        let v_end = skip_pdf_value(dict_body, v_start);
        if &dict_body[k_start..k_end] == target_key {
            return Some(&dict_body[v_start..v_end]);
        }
        i = v_end;
    }
    None
}

fn parse_pdf_leading_usize(slice: &[u8]) -> Option<usize> {
    let trimmed = trim_ascii_bytes(slice);
    let end = trimmed
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if end == 0 {
        return None;
    }
    std::str::from_utf8(&trimmed[..end]).ok()?.parse().ok()
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !crate::svg_compat::is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Derive a deterministic 16-byte digest from `data` and `seed` (zero wall-clock / RNG).
fn deterministic_id_bytes(data: &[u8], seed: u64) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ seed;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15 ^ seed.rotate_left(17);
    for (idx, &b) in data.iter().enumerate() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_add(idx as u64);
        h2 = h2.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h2 ^= h2 >> 33;
    }
    h1 ^= h2 >> 17;
    h2 ^= h1.rotate_left(29);
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&h1.to_be_bytes());
    out[8..].copy_from_slice(&h2.to_be_bytes());
    out
}

fn hex_encode_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn format_uuid_lower(bytes: [u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(36);
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_pdf_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn skip_pdf_ws(data: &[u8], mut i: usize) -> usize {
    while i < data.len() {
        if data[i].is_ascii_whitespace() {
            i += 1;
        } else if data[i] == b'%' {
            while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
        } else {
            break;
        }
    }
    i
}

fn skip_pdf_literal_string(data: &[u8], mut i: usize) -> usize {
    if i >= data.len() || data[i] != b'(' {
        return i;
    }
    i += 1;
    let mut depth = 1usize;
    let mut escaped = false;
    while i < data.len() && depth > 0 {
        let b = data[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
        }
        i += 1;
    }
    i
}

fn skip_pdf_value(data: &[u8], mut i: usize) -> usize {
    i = skip_pdf_ws(data, i);
    if i >= data.len() {
        return i;
    }
    match data[i] {
        b'(' => skip_pdf_literal_string(data, i),
        b'<' if i + 1 < data.len() && data[i + 1] == b'<' => {
            i += 2;
            let mut depth = 1usize;
            while i < data.len() && depth > 0 {
                if data[i] == b'%' {
                    while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                        i += 1;
                    }
                } else if data[i] == b'(' {
                    i = skip_pdf_literal_string(data, i);
                } else if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
                    depth += 1;
                    i += 2;
                } else if data[i] == b'<' {
                    i += 1;
                    while i < data.len() && data[i] != b'>' {
                        i += 1;
                    }
                    i = (i + 1).min(data.len());
                } else if i + 1 < data.len() && data[i] == b'>' && data[i + 1] == b'>' {
                    depth -= 1;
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
            let mut depth = 1usize;
            while i < data.len() && depth > 0 {
                match data[i] {
                    b'(' => i = skip_pdf_literal_string(data, i),
                    b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b']' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            i
        }
        b'/' => {
            i += 1;
            while i < data.len() && !is_pdf_delim_or_ws(data[i]) {
                i += 1;
            }
            i
        }
        _ => {
            let start = i;
            while i < data.len() && !is_pdf_delim_or_ws(data[i]) {
                i += 1;
            }
            // Handle indirect object reference: `<obj> <gen> R`.
            if data[start..i].iter().all(|b| b.is_ascii_digit()) && i > start {
                let g_start = skip_pdf_ws(data, i);
                let mut g_end = g_start;
                while g_end < data.len() && data[g_end].is_ascii_digit() {
                    g_end += 1;
                }
                if g_end > g_start {
                    let r_start = skip_pdf_ws(data, g_end);
                    if r_start < data.len()
                        && data[r_start] == b'R'
                        && (r_start + 1 == data.len() || is_pdf_delim_or_ws(data[r_start + 1]))
                    {
                        return r_start + 1;
                    }
                }
            }
            i
        }
    }
}

/// Remove top-level occurrences of `key` (e.g. `b"/Metadata"`) and their values from a PDF
/// dictionary body so incremental updates never emit duplicate keys.
fn strip_pdf_dict_entry(dict_body: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(dict_body.len());
    let mut i = 0usize;
    while i < dict_body.len() {
        i = skip_pdf_ws(dict_body, i);
        if i >= dict_body.len() {
            break;
        }
        if dict_body[i] != b'/' {
            let next = skip_pdf_value(dict_body, i);
            let end = if next > i { next } else { i + 1 };
            out.extend_from_slice(&dict_body[i..end]);
            out.push(b' ');
            i = end;
            continue;
        }
        let k_start = i;
        let k_end = skip_pdf_value(dict_body, k_start);
        let v_end = skip_pdf_value(dict_body, k_end);
        if &dict_body[k_start..k_end] == key {
            i = v_end;
            continue;
        }
        out.extend_from_slice(&dict_body[k_start..v_end]);
        out.push(b' ');
        i = v_end;
    }
    while out.last().is_some_and(u8::is_ascii_whitespace) {
        out.pop();
    }
    out
}

/// Check whether a top-level dictionary body contains a specific key/name pair (e.g. `/Type` `/Page`).
pub(super) fn dict_has_top_level_key(dict_body: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0usize;
    while i < dict_body.len() {
        i = skip_pdf_ws(dict_body, i);
        if i >= dict_body.len() {
            break;
        }
        if dict_body[i] != b'/' {
            let next = skip_pdf_value(dict_body, i);
            i = if next > i { next } else { i + 1 };
            continue;
        }
        let k_start = i;
        let k_end = skip_pdf_value(dict_body, k_start);
        let v_start = skip_pdf_ws(dict_body, k_end);
        let v_end = skip_pdf_value(dict_body, v_start);
        if &dict_body[k_start..k_end] == key {
            return Some(dict_body[v_start..v_end].to_vec());
        }
        i = v_end;
    }
    None
}

/// Inspect an indirect object slice to see if it is an `[/ICCBased <n> 0 R]` array,
/// returning `<n>` if so.
fn parse_iccbased_cs_ref(obj_slice: &[u8]) -> Option<usize> {
    let open = obj_slice.iter().position(|&b| b == b'[')?;
    let close = obj_slice[open..].iter().position(|&b| b == b']')?;
    let inner = &obj_slice[open + 1..open + close];
    let i = skip_pdf_ws(inner, 0);
    if !inner[i..].starts_with(b"/ICCBased") {
        return None;
    }
    let after = i + b"/ICCBased".len();
    if after < inner.len() && !is_pdf_delim_or_ws(inner[after]) {
        return None;
    }
    parse_pdf_usize_after(&inner[after..], b"")
}

/// Check whether an indirect object is an ICC stream with `/N 4` whose payload matches `expected_icc`.
fn matches_cmyk_icc_stream_obj(obj_slice: &[u8], expected_icc: &[u8]) -> bool {
    let Some(dict) = extract_balanced_dict(obj_slice, 0) else {
        return false;
    };
    if dict_has_top_level_key(dict, b"/N").as_deref() != Some(b"4")
        || dict_has_top_level_key(dict, b"/Subtype").is_some()
        || dict_has_top_level_key(dict, b"/Type").is_some()
    {
        return false;
    }
    let Some(stream_pos) = obj_slice.windows(6).position(|w| w == b"stream") else {
        return false;
    };
    let mut data_start = stream_pos + 6;
    if obj_slice.get(data_start) == Some(&b'\r') && obj_slice.get(data_start + 1) == Some(&b'\n') {
        data_start += 2;
    } else if obj_slice.get(data_start) == Some(&b'\n') {
        data_start += 1;
    } else {
        return false;
    }
    let Some(end_rel) = obj_slice[data_start..]
        .windows(9)
        .position(|w| w == b"endstream")
    else {
        return false;
    };
    let mut data_end = data_start + end_rel;
    if data_end > data_start && obj_slice[data_end - 1] == b'\n' {
        data_end -= 1;
        if data_end > data_start && obj_slice[data_end - 1] == b'\r' {
            data_end -= 1;
        }
    }
    let raw_stream = &obj_slice[data_start..data_end];
    if dict_has_top_level_key(dict, b"/Filter").as_deref() == Some(b"/FlateDecode") {
        miniz_oxide::inflate::decompress_to_vec_zlib(raw_stream)
            .is_ok_and(|decoded| decoded.as_slice() == expected_icc)
    } else {
        raw_stream == expected_icc
    }
}

fn build_pdfx4_xmp_metadata(
    title: &str,
    metadata: &PdfMetadata,
    doc_uuid: &str,
    instance_uuid: &str,
    trapped: bool,
    is_pdfx6: bool,
) -> String {
    let escaped_title = escape_xml_text(title);
    let creator_tool = metadata
        .creator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sorane-typeset");
    let escaped_creator_tool = escape_xml_text(creator_tool);
    let trapped_str = if trapped { "True" } else { "False" };
    let pdfx_ver = if is_pdfx6 { "PDF/X-6" } else { "PDF/X-4" };

    let mut extra_fields = String::new();
    let authors: Vec<&str> = metadata
        .authors
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !authors.is_empty() {
        extra_fields.push_str("\n      <dc:creator>\n        <rdf:Seq>");
        for author in authors {
            let esc = escape_xml_text(author);
            extra_fields.push_str(&format!("\n          <rdf:li>{esc}</rdf:li>"));
        }
        extra_fields.push_str("\n        </rdf:Seq>\n      </dc:creator>");
    }
    if let Some(subject) = metadata
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let esc = escape_xml_text(subject);
        extra_fields.push_str(&format!(
            "\n      <dc:description>\n        <rdf:Alt>\n          <rdf:li xml:lang=\"x-default\">{esc}</rdf:li>\n        </rdf:Alt>\n      </dc:description>"
        ));
    }
    let keywords: Vec<&str> = metadata
        .keywords
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !keywords.is_empty() {
        let esc = escape_xml_text(&keywords.join(", "));
        extra_fields.push_str(&format!("\n      <pdf:Keywords>{esc}</pdf:Keywords>"));
    }

    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
    <rdf:Description rdf:about=\"\"\n\
        xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
        xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\"\n\
        xmlns:pdfxid=\"http://www.npes.org/pdfx/ns/id/\"\n\
        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
        xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\">\n\
      <pdfxid:GTS_PDFXVersion>{pdfx_ver}</pdfxid:GTS_PDFXVersion>\n\
      <pdf:Producer>sorane-typeset</pdf:Producer>\n\
      <pdf:Trapped>{trapped_str}</pdf:Trapped>\n\
      <xmp:CreatorTool>{escaped_creator_tool}</xmp:CreatorTool>\n\
      <xmp:CreateDate>2026-01-01T00:00:00Z</xmp:CreateDate>\n\
      <xmp:ModifyDate>2026-01-01T00:00:00Z</xmp:ModifyDate>\n\
      <xmp:MetadataDate>2026-01-01T00:00:00Z</xmp:MetadataDate>\n\
      <dc:title>\n\
        <rdf:Alt>\n\
          <rdf:li xml:lang=\"x-default\">{escaped_title}</rdf:li>\n\
        </rdf:Alt>\n\
      </dc:title>{extra_fields}\n\
      <xmpMM:DocumentID>uuid:{doc_uuid}</xmpMM:DocumentID>\n\
      <xmpMM:InstanceID>uuid:{instance_uuid}</xmpMM:InstanceID>\n\
      <xmpMM:VersionID>1</xmpMM:VersionID>\n\
      <xmpMM:RenditionClass>default</xmpMM:RenditionClass>\n\
    </rdf:Description>\n\
  </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"r\"?>"
    )
}

/// Sentinel coordinates used by `pdf/mod.rs` to identify prepress-tagged Form XObjects.
pub(super) const PREPRESS_SENTINEL_X0: f32 = -98765.0;
pub(super) const PREPRESS_SENTINEL_Y0: f32 = -43210.0;

fn next_pdf_token(data: &[u8], i: usize) -> Option<(&[u8], usize)> {
    let start = skip_pdf_ws(data, i);
    if start >= data.len() {
        return None;
    }
    let mut end = start;
    while end < data.len() && !is_pdf_delim_or_ws(data[end]) {
        end += 1;
    }
    if end == start {
        return Some((&data[start..start + 1], start + 1));
    }
    Some((&data[start..end], end))
}

fn parse_f64_token(tok: &[u8]) -> Option<f64> {
    std::str::from_utf8(tok).ok()?.parse::<f64>().ok()
}

/// Detect and strip the leading sentinel clip-and-pop sequence from a Form XObject content stream:
/// `q -98765 -43210 m <x2> -43210 l <x2> -43209 l h W n Q`
/// returning `(marker_id, remaining_stream_bytes)`.
fn parse_and_strip_prepress_sentinel(content: &[u8]) -> Option<(u32, &[u8])> {
    let (t0, p) = next_pdf_token(content, 0)?;
    if t0 != b"q" {
        return None;
    }
    let (tx0, p) = next_pdf_token(content, p)?;
    let (ty0, p) = next_pdf_token(content, p)?;
    let (tm, p) = next_pdf_token(content, p)?;
    if tm != b"m" {
        return None;
    }
    let x0 = parse_f64_token(tx0)?;
    let y0 = parse_f64_token(ty0)?;
    if (x0 - f64::from(PREPRESS_SENTINEL_X0)).abs() > 0.01
        || (y0 - f64::from(PREPRESS_SENTINEL_Y0)).abs() > 0.01
    {
        return None;
    }

    let (tx1, p) = next_pdf_token(content, p)?;
    let (ty1, p) = next_pdf_token(content, p)?;
    let (tl1, p) = next_pdf_token(content, p)?;
    if tl1 != b"l" {
        return None;
    }
    let x1 = parse_f64_token(tx1)?;
    let y1 = parse_f64_token(ty1)?;
    if (y1 - f64::from(PREPRESS_SENTINEL_Y0)).abs() > 0.01 {
        return None;
    }

    let (tx2, p) = next_pdf_token(content, p)?;
    let (ty2, p) = next_pdf_token(content, p)?;
    let (tl2, p) = next_pdf_token(content, p)?;
    if tl2 != b"l" {
        return None;
    }
    let x2 = parse_f64_token(tx2)?;
    let y2 = parse_f64_token(ty2)?;
    if (x2 - x1).abs() > 0.01 || (y2 - (f64::from(PREPRESS_SENTINEL_Y0) + 1.0)).abs() > 0.01 {
        return None;
    }

    let (th, p) = next_pdf_token(content, p)?;
    let (tw, p) = next_pdf_token(content, p)?;
    let (tn, p) = next_pdf_token(content, p)?;
    let (tq, p) = next_pdf_token(content, p)?;
    if th != b"h" || tw != b"W" || tn != b"n" || tq != b"Q" {
        return None;
    }

    let delta = (x1 - f64::from(PREPRESS_SENTINEL_X0)).round() as i64;
    if delta < 1 || delta > i64::from(u32::MAX) {
        return None;
    }
    let rest_start = skip_pdf_ws(content, p);
    Some((delta as u32, &content[rest_start..]))
}

/// Extract and optionally zlib-decompress the stream bytes of a PDF stream indirect object.
fn extract_decoded_obj_stream(obj_slice: &[u8], dict: &[u8]) -> Option<Vec<u8>> {
    // Locate `stream` after the object's top-level dictionary.
    let dict_start = obj_slice.windows(2).position(|w| w == b"<<")?;
    let dict_end = dict_start + 2 + dict.len() + 2;
    let after_dict = obj_slice.get(dict_end..)?;
    let stream_rel = after_dict.windows(6).position(|w| w == b"stream")?;
    let mut data_start = dict_end + stream_rel + 6;
    if obj_slice.get(data_start) == Some(&b'\r') && obj_slice.get(data_start + 1) == Some(&b'\n') {
        data_start += 2;
    } else if obj_slice.get(data_start) == Some(&b'\n') {
        data_start += 1;
    } else {
        return None;
    }
    let endstream_pos = find_bytes_rpos(&obj_slice[data_start..], b"endstream")?;
    let mut data_end = data_start + endstream_pos;
    if data_end > data_start && obj_slice[data_end - 1] == b'\n' {
        data_end -= 1;
        if data_end > data_start && obj_slice[data_end - 1] == b'\r' {
            data_end -= 1;
        }
    }
    let raw = &obj_slice[data_start..data_end];
    let filter_val = dict_has_top_level_key(dict, b"/Filter");
    match filter_val.as_deref() {
        None => Some(raw.to_vec()),
        Some(fv) if fv.windows(12).any(|w| w == b"/FlateDecode") => {
            miniz_oxide::inflate::decompress_to_vec_zlib(raw).ok()
        }
        _ => None,
    }
}

/// Resolve a PDF value that is either an inline `<< ... >>` dictionary or an indirect `<n> 0 R`
/// reference into its inner dictionary body bytes.
fn resolve_dict_value<'a>(
    pdf: &'a [u8],
    offsets: &BTreeMap<usize, usize>,
    val: &'a [u8],
) -> Option<&'a [u8]> {
    let i = skip_pdf_ws(val, 0);
    if val.get(i..i + 2) == Some(b"<<") {
        extract_balanced_dict(val, i)
    } else if let Some(obj_num) = parse_pdf_usize_after(&val[i..], b"") {
        find_indirect_obj_dict(pdf, offsets, obj_num)
    } else {
        None
    }
}

/// Return a self-contained inline `/Resources` dictionary body with `/<gs_name> <gs_obj> 0 R`
/// merged into its `/ExtGState` sub-dictionary.
fn merge_ext_gstate_into_resources(
    pdf: &[u8],
    offsets: &BTreeMap<usize, usize>,
    form_dict: &[u8],
    gs_name: &str,
    gs_obj: usize,
) -> Vec<u8> {
    let res_body: Vec<u8> = dict_has_top_level_key(form_dict, b"/Resources")
        .and_then(|val| resolve_dict_value(pdf, offsets, &val).map(|s| s.to_vec()))
        .unwrap_or_default();

    let ext_body: Vec<u8> = dict_has_top_level_key(&res_body, b"/ExtGState")
        .and_then(|val| resolve_dict_value(pdf, offsets, &val).map(|s| s.to_vec()))
        .unwrap_or_default();

    let gs_key = format!("/{gs_name}");
    let mut new_ext = strip_pdf_dict_entry(&ext_body, gs_key.as_bytes());
    if !new_ext.is_empty() && !new_ext.ends_with(b" ") {
        new_ext.push(b' ');
    }
    new_ext.extend_from_slice(format!("/{gs_name} {gs_obj} 0 R").as_bytes());

    let mut new_res = strip_pdf_dict_entry(&res_body, b"/ExtGState");
    if !new_res.is_empty() && !new_res.ends_with(b" ") {
        new_res.push(b' ');
    }
    new_res.extend_from_slice(b"/ExtGState << ");
    new_res.extend_from_slice(&new_ext);
    new_res.extend_from_slice(b" >>");
    new_res
}

struct MatchedPrepressForm {
    obj_num: usize,
    dict_body: Vec<u8>,
    stripped_stream: Vec<u8>,
    tag: PrepressFormTag,
}

/// Append a unified deterministic incremental update handling:
/// 1. Overprint `/ExtGState` injection (`/OP`, `/op`, `/OPM 1`) on sentinel-tagged Form XObjects,
/// 2. ISO 19593-1 PDF Processing Steps OCG layers (`/Type /OCG` with `/GTS_Metadata << /GTS_ProcStepsGroup ... >>`,
///    `/OC` references on Form XObjects, and `/Catalog /OCProperties` conforming to ISO 15930-7 §6.16),
/// 3. Optional strict ISO 15930-7 (PDF/X-4:2010) finalization (validated 4-channel CMYK `prtr` ICC
///    `/DestOutputProfile` with deduplication, `/DeviceCMYK` normalization, page CMYK `/Group`,
///    `/ArtBox` removal, uncompressed XMP metadata, and synchronized `/Info` dictionary).
pub(super) fn append_prepress_and_pdfx4(
    mut pdf: Vec<u8>,
    prepress_tags: &[PrepressFormTag],
    pdfx4_params: Option<&PdfX4Params<'_>>,
    raster_cmm: Option<&super::cmm::IccCmykTransform>,
    separation_plate: Option<super::cmm::SeparationPlate>,
) -> Result<Vec<u8>, TypesetError> {
    if prepress_tags.is_empty()
        && pdfx4_params.is_none()
        && raster_cmm.is_none()
        && separation_plate.is_none()
    {
        return Ok(pdf);
    }
    if let Some(params) = pdfx4_params {
        validate_cmyk_output_profile_for_pdfx(params.icc_bytes, params.is_pdfx6)?;
    }

    let startxref_pos = find_bytes_rpos(&pdf, b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("missing startxref in base PDF".to_owned()))?;
    let prev_xref = parse_pdf_usize_after(&pdf[startxref_pos..], b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("malformed startxref offset".to_owned()))?;
    let trailer_pos = find_bytes_rpos(&pdf[..startxref_pos], b"trailer")
        .ok_or_else(|| TypesetError::PdfEncode("missing trailer in base PDF".to_owned()))?;
    let trailer_dict = extract_balanced_dict(&pdf, trailer_pos)
        .ok_or_else(|| TypesetError::PdfEncode("malformed trailer dictionary".to_owned()))?
        .to_vec();

    let orig_size = find_pdf_dict_entry(&trailer_dict, b"/Size")
        .and_then(parse_pdf_leading_usize)
        .ok_or_else(|| TypesetError::PdfEncode("missing /Size in PDF trailer".to_owned()))?;
    let root_obj = find_pdf_dict_entry(&trailer_dict, b"/Root")
        .and_then(parse_pdf_leading_usize)
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root in PDF trailer".to_owned()))?;
    let existing_info_obj =
        find_pdf_dict_entry(&trailer_dict, b"/Info").and_then(parse_pdf_leading_usize);

    let base_offsets = parse_xref_table_offsets(&pdf, prev_xref);

    // Preserve optional `/ID [...]` array from the original trailer, or derive deterministically.
    let id_clause: Vec<u8> = find_pdf_dict_entry(&trailer_dict, b"/ID")
        .filter(|val| val.starts_with(b"[") && val.ends_with(b"]"))
        .map(|val| {
            let mut clause = Vec::with_capacity(4 + val.len());
            clause.extend_from_slice(b"/ID ");
            clause.extend_from_slice(val);
            clause
        })
        .unwrap_or_else(|| {
            let hex = hex_encode_upper(&deterministic_id_bytes(&pdf, 0x5044_4658_3449_4431));
            format!("/ID [<{hex}> <{hex}>]").into_bytes()
        });

    let raw_root_body = find_indirect_obj_dict(&pdf, &base_offsets, root_obj)
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root catalog object".to_owned()))?
        .to_vec();

    let mut existing_cmyk_icc_obj: Option<usize> = None;
    let mut cmyk_icc_objs = std::collections::BTreeSet::new();
    let mut page_updates: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut matched_forms: Vec<MatchedPrepressForm> = Vec::new();
    let mut prepared_images: Vec<(usize, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut used_overprints = std::collections::BTreeSet::new();
    let mut used_steps = std::collections::BTreeSet::new();

    for &obj_num in base_offsets.keys() {
        let Some(slice) = read_indirect_obj_slice(&pdf, &base_offsets, obj_num) else {
            continue;
        };
        if let Some(params) = pdfx4_params
            && matches_cmyk_icc_stream_obj(slice, params.icc_bytes)
        {
            cmyk_icc_objs.insert(obj_num);
            existing_cmyk_icc_obj.get_or_insert(obj_num);
            continue;
        }
        let Some(dict) = extract_balanced_dict(slice, 0) else {
            continue;
        };
        if (raster_cmm.is_some() || separation_plate.is_some())
            && dict_has_top_level_key(dict, b"/Subtype").as_deref() == Some(b"/Image")
            && let Some(rewritten) =
                rewrite_raster_image_xobject(slice, dict, raster_cmm, separation_plate)
        {
            prepared_images.push((obj_num, rewritten.0, rewritten.1));
            continue;
        }
        if !prepress_tags.is_empty()
            && dict_has_top_level_key(dict, b"/Subtype").as_deref() == Some(b"/Form")
            && let Some(decoded) = extract_decoded_obj_stream(slice, dict)
            && let Some((marker_id, stripped)) = parse_and_strip_prepress_sentinel(&decoded)
            && let Some(tag) = prepress_tags.get(marker_id.saturating_sub(1) as usize)
        {
            if tag.overprint != EffectiveOverprint::None {
                used_overprints.insert(tag.overprint);
            }
            if let Some(ref step) = tag.processing_step {
                used_steps.insert(step.clone());
            }
            matched_forms.push(MatchedPrepressForm {
                obj_num,
                dict_body: dict.to_vec(),
                stripped_stream: stripped.to_vec(),
                tag: tag.clone(),
            });
            continue;
        }
        if pdfx4_params.is_some()
            && dict_has_top_level_key(dict, b"/Type").as_deref() == Some(b"/Page")
        {
            let has_group = dict_has_top_level_key(dict, b"/Group").is_some();
            let has_artbox = dict_has_top_level_key(dict, b"/ArtBox").is_some();
            if !has_group || has_artbox {
                let mut body = if has_artbox {
                    strip_pdf_dict_entry(dict, b"/ArtBox")
                } else {
                    dict.to_vec()
                };
                if !has_group {
                    if !body.is_empty() && !body.ends_with(b" ") {
                        body.push(b' ');
                    }
                    body.extend_from_slice(
                        b"/Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>",
                    );
                }
                page_updates.push((obj_num, body));
            }
        }
    }

    if matched_forms.is_empty() && prepared_images.is_empty() && pdfx4_params.is_none() {
        return Ok(pdf);
    }

    let mut cmyk_cs_objs_to_normalize: Vec<usize> = Vec::new();
    if pdfx4_params.is_some() && !cmyk_icc_objs.is_empty() {
        for &obj_num in base_offsets.keys() {
            let Some(slice) = read_indirect_obj_slice(&pdf, &base_offsets, obj_num) else {
                continue;
            };
            if let Some(icc_ref) = parse_iccbased_cs_ref(slice)
                && cmyk_icc_objs.contains(&icc_ref)
            {
                cmyk_cs_objs_to_normalize.push(obj_num);
            }
        }
    }

    // Allocate new object numbers deterministically with overflow checks.
    let alloc_obj = |next: &mut usize| -> Result<usize, TypesetError> {
        let num = *next;
        *next = next
            .checked_add(1)
            .ok_or_else(|| TypesetError::PdfEncode("PDF object number overflow".to_owned()))?;
        Ok(num)
    };
    let mut next_obj = orig_size;

    let mut overprint_gs_objs: BTreeMap<EffectiveOverprint, usize> = BTreeMap::new();
    for mode in used_overprints {
        overprint_gs_objs.insert(mode, alloc_obj(&mut next_obj)?);
    }

    let mut step_ocg_objs: BTreeMap<ProcessingStep, usize> = BTreeMap::new();
    for step in used_steps {
        step_ocg_objs.insert(step, alloc_obj(&mut next_obj)?);
    }

    let pdfx4_objs = if pdfx4_params.is_some() {
        let (icc_obj, write_icc_obj) = match existing_cmyk_icc_obj {
            Some(existing) => (existing, false),
            None => (alloc_obj(&mut next_obj)?, true),
        };
        let oi_obj = alloc_obj(&mut next_obj)?;
        let meta_obj = alloc_obj(&mut next_obj)?;
        let info_obj = match existing_info_obj {
            Some(num) => num,
            None => alloc_obj(&mut next_obj)?,
        };
        Some((icc_obj, write_icc_obj, oi_obj, meta_obj, info_obj))
    } else {
        None
    };

    let new_size = next_obj;

    // Pre-compute updated Form XObject resources while `pdf` still only holds base objects.
    let mut prepared_forms: Vec<(usize, Vec<u8>, Vec<u8>)> =
        Vec::with_capacity(matched_forms.len());
    for form in matched_forms {
        let mut dict_body = strip_pdf_dict_entry(&form.dict_body, b"/Length");
        dict_body = strip_pdf_dict_entry(&dict_body, b"/Filter");
        dict_body = strip_pdf_dict_entry(&dict_body, b"/OC");

        let final_stream_plain = if let Some(gs_name) = form.tag.overprint.gs_name()
            && let Some(&gs_obj) = overprint_gs_objs.get(&form.tag.overprint)
        {
            let new_res = merge_ext_gstate_into_resources(
                &pdf,
                &base_offsets,
                &form.dict_body,
                gs_name,
                gs_obj,
            );
            dict_body = strip_pdf_dict_entry(&dict_body, b"/Resources");
            if !dict_body.is_empty() && !dict_body.ends_with(b" ") {
                dict_body.push(b' ');
            }
            dict_body.extend_from_slice(b"/Resources << ");
            dict_body.extend_from_slice(&new_res);
            dict_body.extend_from_slice(b" >>");

            let mut s = Vec::with_capacity(form.stripped_stream.len() + 24);
            s.extend_from_slice(format!("q\n/{gs_name} gs\n").as_bytes());
            s.extend_from_slice(&form.stripped_stream);
            if !s.ends_with(b"\n") {
                s.push(b'\n');
            }
            s.extend_from_slice(b"Q\n");
            s
        } else {
            form.stripped_stream
        };

        if let Some(ref step) = form.tag.processing_step
            && let Some(&ocg_obj) = step_ocg_objs.get(step)
        {
            if !dict_body.is_empty() && !dict_body.ends_with(b" ") {
                dict_body.push(b' ');
            }
            dict_body.extend_from_slice(format!("/OC {ocg_obj} 0 R").as_bytes());
        }

        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&final_stream_plain, 6);
        if !dict_body.is_empty() && !dict_body.ends_with(b" ") {
            dict_body.push(b' ');
        }
        dict_body.extend_from_slice(
            format!("/Filter /FlateDecode /Length {}", compressed.len()).as_bytes(),
        );
        prepared_forms.push((form.obj_num, dict_body, compressed));
    }

    let existing_info_body = if pdfx4_params.is_some() {
        existing_info_obj
            .and_then(|num| find_indirect_obj_dict(&pdf, &base_offsets, num))
            .map(|s| {
                let mut b = s.to_vec();
                for key in [
                    b"/GTS_PDFXVersion".as_slice(),
                    b"/Trapped".as_slice(),
                    b"/ModDate".as_slice(),
                    b"/CreationDate".as_slice(),
                    b"/Title".as_slice(),
                    b"/Author".as_slice(),
                    b"/Subject".as_slice(),
                    b"/Keywords".as_slice(),
                    b"/Creator".as_slice(),
                    b"/Producer".as_slice(),
                ] {
                    b = strip_pdf_dict_entry(&b, key);
                }
                b
            })
    } else {
        None
    };

    let xmp_xml = pdfx4_params.map(|params| {
        let doc_uuid = params
            .metadata
            .document_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| {
                format_uuid_lower(deterministic_id_bytes(id.as_bytes(), 0x584d_5044_4f43_4944))
            })
            .unwrap_or_else(|| {
                format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5044_4f43_4944))
            });
        let instance_uuid = format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5049_4e53_5431));
        build_pdfx4_xmp_metadata(
            params.title,
            params.metadata,
            &doc_uuid,
            &instance_uuid,
            params.trapped,
            params.is_pdfx6,
        )
    });

    if !pdf.ends_with(b"\n") {
        pdf.push(b'\n');
    }

    let mut offsets: Vec<(usize, usize)> = Vec::new();

    // A. Overprint `/ExtGState` dictionaries (`/OP`, `/op`, `/OPM 1`).
    for (mode, gs_obj) in &overprint_gs_objs {
        if let Some(body) = mode.gs_dict_body() {
            offsets.push((*gs_obj, pdf.len()));
            pdf.extend_from_slice(format!("{gs_obj} 0 obj\n<< ").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b" >>\nendobj\n");
        }
    }

    // B. ISO 19593-1 PDF Processing Steps `/Type /OCG` objects.
    for (step, ocg_obj) in &step_ocg_objs {
        offsets.push((*ocg_obj, pdf.len()));
        let name_str = format_pdf_text_string(&step.layer_name());
        let print_state = if step.is_printing() { "/ON" } else { "/OFF" };
        let type_entry = match &step.step_type {
            Some(ty) => format!(" /GTS_ProcStepsType /{ty}"),
            None => String::new(),
        };
        pdf.extend_from_slice(
            format!(
                "{ocg_obj} 0 obj\n<< /Type /OCG /Name {name_str} /Intent [/View /Design] /Usage << /Print << /PrintState {print_state} >> /View << /ViewState /ON >> >> /GTS_Metadata << /GTS_ProcStepsGroup /{}{type_entry} >> >>\nendobj\n",
                step.group
            )
            .as_bytes(),
        );
    }

    // C. Rewritten Form XObjects with sentinel stripped, overprint `gs` applied, and `/OC` attached.
    for (form_obj, dict_body, compressed) in prepared_forms {
        offsets.push((form_obj, pdf.len()));
        pdf.extend_from_slice(format!("{form_obj} 0 obj\n<< ").as_bytes());
        pdf.extend_from_slice(&dict_body);
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    // C2. Rewritten Image XObjects converted to `/DeviceCMYK` or single-plate `/DeviceGray`.
    for (img_obj, dict_body, compressed) in prepared_images {
        offsets.push((img_obj, pdf.len()));
        pdf.extend_from_slice(format!("{img_obj} 0 obj\n<< ").as_bytes());
        pdf.extend_from_slice(&dict_body);
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    // D. PDF/X-4 objects (ICC profile, DeviceCMYK normalization, Page CMYK groups, OutputIntent, XMP, Info).
    if let (Some(params), Some((icc_obj, write_icc_obj, oi_obj, meta_obj, info_obj)), Some(xmp)) =
        (pdfx4_params, pdfx4_objs, xmp_xml)
    {
        let escaped_intent = escape_pdf_literal(params.intent_name);

        if write_icc_obj {
            offsets.push((icc_obj, pdf.len()));
            pdf.extend_from_slice(
                format!(
                    "{icc_obj} 0 obj\n<< /N 4 /Length {} >>\nstream\n",
                    params.icc_bytes.len()
                )
                .as_bytes(),
            );
            pdf.extend_from_slice(params.icc_bytes);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
        }

        for cs_obj in cmyk_cs_objs_to_normalize {
            offsets.push((cs_obj, pdf.len()));
            pdf.extend_from_slice(format!("{cs_obj} 0 obj\n/DeviceCMYK\nendobj\n").as_bytes());
        }

        for (page_obj, page_body) in page_updates {
            offsets.push((page_obj, pdf.len()));
            pdf.extend_from_slice(format!("{page_obj} 0 obj\n<< ").as_bytes());
            pdf.extend_from_slice(&page_body);
            pdf.extend_from_slice(b" >>\nendobj\n");
        }

        offsets.push((oi_obj, pdf.len()));
        pdf.extend_from_slice(
            format!(
                "{oi_obj} 0 obj\n<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier ({escaped_intent}) /OutputCondition ({escaped_intent}) /RegistryName (http://www.color.org) /Info ({escaped_intent}) /DestOutputProfile {icc_obj} 0 R >>\nendobj\n"
            )
            .as_bytes(),
        );

        offsets.push((meta_obj, pdf.len()));
        pdf.extend_from_slice(
            format!(
                "{meta_obj} 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
                xmp.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(xmp.as_bytes());
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        offsets.push((info_obj, pdf.len()));
        pdf.extend_from_slice(format!("{info_obj} 0 obj\n<< ").as_bytes());
        if let Some(ref body) = existing_info_body
            && !body.is_empty()
        {
            pdf.extend_from_slice(body);
            pdf.push(b' ');
        }
        let creator_str = params
            .metadata
            .creator
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("sorane-typeset");
        pdf.extend_from_slice(
            format!("/Title {} ", format_pdf_text_string(params.title)).as_bytes(),
        );
        let authors: Vec<&str> = params
            .metadata
            .authors
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !authors.is_empty() {
            pdf.extend_from_slice(
                format!("/Author {} ", format_pdf_text_string(&authors.join(", "))).as_bytes(),
            );
        }
        if let Some(subject) = params
            .metadata
            .subject
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pdf.extend_from_slice(
                format!("/Subject {} ", format_pdf_text_string(subject)).as_bytes(),
            );
        }
        let keywords: Vec<&str> = params
            .metadata
            .keywords
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !keywords.is_empty() {
            pdf.extend_from_slice(
                format!(
                    "/Keywords {} ",
                    format_pdf_text_string(&keywords.join(", "))
                )
                .as_bytes(),
            );
        }
        let trapped_pdf = if params.trapped { "/True" } else { "/False" };
        let pdfx_ver = if params.is_pdfx6 {
            "PDF/X-6"
        } else {
            "PDF/X-4"
        };
        pdf.extend_from_slice(
            format!(
                "/Creator {} /Producer (sorane-typeset) /CreationDate (D:20260101000000Z) /ModDate (D:20260101000000Z) /GTS_PDFXVersion ({pdfx_ver}) /Trapped {trapped_pdf} >>\nendobj\n",
                format_pdf_text_string(creator_str)
            )
            .as_bytes(),
        );
    }

    // E. Updated `/Catalog` object whenever OCGs or PDF/X-4 metadata/OutputIntents were added.
    if !step_ocg_objs.is_empty() || pdfx4_objs.is_some() {
        let mut root_body = raw_root_body;
        if !step_ocg_objs.is_empty() {
            root_body = strip_pdf_dict_entry(&root_body, b"/OCProperties");
        }
        if pdfx4_objs.is_some() {
            root_body = strip_pdf_dict_entry(&root_body, b"/OutputIntents");
            root_body = strip_pdf_dict_entry(&root_body, b"/Metadata");
        }
        offsets.push((root_obj, pdf.len()));
        pdf.extend_from_slice(format!("{root_obj} 0 obj\n<< ").as_bytes());
        pdf.extend_from_slice(&root_body);
        if !step_ocg_objs.is_empty() {
            let refs: Vec<String> = step_ocg_objs.values().map(|n| format!("{n} 0 R")).collect();
            let refs_joined = refs.join(" ");
            pdf.extend_from_slice(
                format!(
                    " /OCProperties << /OCGs [{refs_joined}] /D << /Name (Default) /BaseState /ON /Order [{refs_joined}] /ON [{refs_joined}] >> >>"
                )
                .as_bytes(),
            );
        }
        if let Some((_, _, oi_obj, meta_obj, _)) = pdfx4_objs {
            pdf.extend_from_slice(
                format!(" /Metadata {meta_obj} 0 R /OutputIntents [{oi_obj} 0 R]").as_bytes(),
            );
        }
        pdf.extend_from_slice(b" >>\nendobj\n");
    }

    // F. Incremental `xref` table (sorted by object number) + trailer.
    offsets.sort_by_key(|&(num, _)| num);
    let new_xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n");
    for (obj_num, off) in offsets {
        pdf.extend_from_slice(format!("{obj_num} 1\n{off:010} 00000 n \n").as_bytes());
    }
    let info_clause = match pdfx4_objs.map(|(_, _, _, _, i)| i).or(existing_info_obj) {
        Some(i) => format!(" /Info {i} 0 R"),
        None => String::new(),
    };
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {new_size} /Root {root_obj} 0 R{info_clause} /Prev {prev_xref} "
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&id_clause);
    pdf.extend_from_slice(format!(" >>\nstartxref\n{new_xref_offset}\n%%EOF\n").as_bytes());
    Ok(pdf)
}

/// Rewrite a FlateDecode 8-bit `/Subtype /Image` XObject from sRGB -> `/DeviceCMYK` (via ICC CMM)
/// and/or into a single-plate `/DeviceGray` separation density proof.
fn rewrite_raster_image_xobject(
    obj_slice: &[u8],
    dict: &[u8],
    raster_cmm: Option<&super::cmm::IccCmykTransform>,
    separation_plate: Option<super::cmm::SeparationPlate>,
) -> Option<(Vec<u8>, Vec<u8>)> {
    // Only rewrite uncompressed or FlateDecode 8-bit color images (skip DCTDecode/JPX/1-bit masks).
    if parse_pdf_usize_after(dict, b"/BitsPerComponent") != Some(8) {
        return None;
    }
    if dict_has_top_level_key(dict, b"/ImageMask").is_some() {
        return None;
    }
    if let Some(filter) = dict_has_top_level_key(dict, b"/Filter")
        && filter != b"/FlateDecode"
        && filter != b"[/FlateDecode]"
    {
        return None;
    }
    let width = parse_pdf_usize_after(dict, b"/Width")?;
    let height = parse_pdf_usize_after(dict, b"/Height")?;
    let px_count = width.checked_mul(height)?;
    if px_count == 0 || px_count > 64_000_000 {
        return None;
    }
    let decoded = extract_decoded_obj_stream(obj_slice, dict)?;
    let is_rgb = decoded.len() == px_count.checked_mul(3)?;
    let is_cmyk = decoded.len() == px_count.checked_mul(4)?;
    if !is_rgb && !is_cmyk {
        return None;
    }

    let (target_cs, out_pixels): (&[u8], Vec<u8>) = if let Some(plate) = separation_plate {
        let mut gray = Vec::with_capacity(px_count);
        if is_rgb {
            let fallback;
            let tf = match raster_cmm {
                Some(c) => c,
                None => {
                    fallback = super::cmm::IccCmykTransform::analytic_fallback(
                        super::cmm::RenderingIntent::Perceptual,
                        true,
                    );
                    &fallback
                }
            };
            for px in decoded.as_chunks::<3>().0 {
                let cmyk = tf.srgb_to_cmyk_fast(px[0], px[1], px[2]);
                gray.push(255_u8.saturating_sub(plate.extract(cmyk)));
            }
        } else {
            for px in decoded.as_chunks::<4>().0 {
                gray.push(255_u8.saturating_sub(plate.extract(*px)));
            }
        }
        (b"/DeviceGray", gray)
    } else if let Some(tf) = raster_cmm
        && is_rgb
    {
        let mut cmyk_buf = Vec::with_capacity(px_count * 4);
        for px in decoded.as_chunks::<3>().0 {
            cmyk_buf.extend_from_slice(&tf.srgb_to_cmyk_fast(px[0], px[1], px[2]));
        }
        (b"/DeviceCMYK", cmyk_buf)
    } else {
        return None;
    };

    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&out_pixels, 6);
    let mut new_dict = strip_pdf_dict_entry(dict, b"/ColorSpace");
    new_dict = strip_pdf_dict_entry(&new_dict, b"/Length");
    new_dict = strip_pdf_dict_entry(&new_dict, b"/Filter");
    new_dict = strip_pdf_dict_entry(&new_dict, b"/DecodeParms");
    if !new_dict.is_empty() && !new_dict.ends_with(b" ") {
        new_dict.push(b' ');
    }
    new_dict.extend_from_slice(b"/ColorSpace ");
    new_dict.extend_from_slice(target_cs);
    new_dict.extend_from_slice(
        format!(" /Filter /FlateDecode /Length {}", compressed.len()).as_bytes(),
    );
    Some((new_dict, compressed))
}
