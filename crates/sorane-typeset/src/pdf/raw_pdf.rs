// SPDX-License-Identifier: MIT OR Apache-2.0

//! Low-level deterministic PDF byte/xref/dictionary scanner shared by `pdf::pdfx4` and `pdf::preflight`.

use std::collections::BTreeMap;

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

pub(super) fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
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

pub(super) fn find_pdf_dict_entry<'a>(dict_body: &'a [u8], target_key: &[u8]) -> Option<&'a [u8]> {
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

pub(super) fn parse_pdf_leading_usize(slice: &[u8]) -> Option<usize> {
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

pub(super) fn is_pdf_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

pub(super) fn skip_pdf_ws(data: &[u8], mut i: usize) -> usize {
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

pub(super) fn skip_pdf_literal_string(data: &[u8], mut i: usize) -> usize {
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

pub(super) fn skip_pdf_value(data: &[u8], mut i: usize) -> usize {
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
pub(super) fn strip_pdf_dict_entry(dict_body: &[u8], key: &[u8]) -> Vec<u8> {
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

pub(super) fn next_pdf_token(data: &[u8], i: usize) -> Option<(&[u8], usize)> {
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

pub(super) fn parse_f64_token(tok: &[u8]) -> Option<f64> {
    std::str::from_utf8(tok).ok()?.parse::<f64>().ok()
}

pub(super) fn extract_decoded_obj_stream(obj_slice: &[u8], dict: &[u8]) -> Option<Vec<u8>> {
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
pub(super) fn resolve_dict_value<'a>(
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
