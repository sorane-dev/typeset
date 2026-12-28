// SPDX-License-Identifier: MIT OR Apache-2.0

//! PDF/X-4 CMYK ICC `/OutputIntents` and XMP metadata incremental update writer.

use crate::TypesetError;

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

fn find_bytes_rpos(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn parse_pdf_usize_after(slice: &[u8], key: &[u8]) -> Option<usize> {
    let pos = slice
        .windows(key.len())
        .position(|w| w == key)
        .map(|p| p + key.len())?;
    let rest = &slice[pos..];
    let start = rest.iter().position(|b| !b.is_ascii_whitespace())?;
    let digits = &rest[start..];
    let end = digits
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

fn extract_balanced_dict(data: &[u8], start_search: usize) -> Option<&[u8]> {
    let open = data[start_search..]
        .windows(2)
        .position(|w| w == b"<<")
        .map(|p| start_search + p)?;
    let mut i = open + 2;
    let mut depth = 1usize;
    let mut in_string = 0usize;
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

/// Look up an indirect object's byte offset from a classic ASCII `xref` table at `xref_offset`.
fn lookup_xref_obj_offset(pdf: &[u8], xref_offset: usize, target_obj: usize) -> Option<usize> {
    let tail = pdf.get(xref_offset..)?;
    let text = std::str::from_utf8(tail).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "xref" {
        return None;
    }
    while let Some(header) = lines.next() {
        let h = header.trim();
        if h.is_empty() {
            continue;
        }
        if h.starts_with("trailer") {
            break;
        }
        let mut parts = h.split_ascii_whitespace();
        let first_obj: usize = parts.next()?.parse().ok()?;
        let count: usize = parts.next()?.parse().ok()?;
        for i in 0..count {
            let entry = lines.next()?;
            if first_obj + i == target_obj {
                let mut eparts = entry.split_ascii_whitespace();
                let offset: usize = eparts.next()?.parse().ok()?;
                let _gen = eparts.next()?;
                let status = eparts.next()?;
                if status == "n" {
                    return Some(offset);
                }
                return None;
            }
        }
    }
    None
}

fn find_indirect_obj_dict(pdf: &[u8], xref_offset: usize, obj_num: usize) -> Option<&[u8]> {
    let needle = format!("{obj_num} 0 obj");
    let nb = needle.as_bytes();
    if let Some(off) = lookup_xref_obj_offset(pdf, xref_offset, obj_num)
        && pdf.get(off..off + nb.len()) == Some(nb)
    {
        return extract_balanced_dict(pdf, off + nb.len());
    }
    let mut search = 0usize;
    while search + nb.len() <= pdf.len() {
        let rel = pdf[search..].windows(nb.len()).position(|w| w == nb)?;
        let pos = search + rel;
        let valid_before = pos == 0 || matches!(pdf[pos - 1], b'\n' | b'\r');
        let after_idx = pos + nb.len();
        let valid_after = after_idx < pdf.len()
            && (pdf[after_idx].is_ascii_whitespace() || pdf[after_idx] == b'<');
        if valid_before && valid_after {
            return extract_balanced_dict(pdf, after_idx);
        }
        search = pos + 1;
    }
    None
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c == '\t' || c == '\n' || c == '\r' || (c >= ' ' && c != '\u{7f}') => out.push(c),
            _ => {}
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
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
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
                if data[i] == b'(' {
                    i = skip_pdf_literal_string(data, i);
                } else if i + 1 < data.len() && data[i] == b'<' && data[i + 1] == b'<' {
                    depth += 1;
                    i += 2;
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

fn build_pdfx4_xmp_metadata(title: &str, doc_uuid: &str, instance_uuid: &str) -> String {
    let escaped_title = escape_xml_text(title);
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/"
        xmlns:pdf="http://ns.adobe.com/pdf/1.3/"
        xmlns:pdfxid="http://www.npes.org/pdfx/ns/id/"
        xmlns:xmp="http://ns.adobe.com/xap/1.0/"
        xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/">
      <pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>
      <pdf:Producer>sorane-typeset</pdf:Producer>
      <pdf:Trapped>False</pdf:Trapped>
      <xmp:CreatorTool>sorane-typeset</xmp:CreatorTool>
      <xmp:CreateDate>2026-01-01T00:00:00Z</xmp:CreateDate>
      <xmp:ModifyDate>2026-01-01T00:00:00Z</xmp:ModifyDate>
      <dc:title>
        <rdf:Alt>
          <rdf:li xml:lang="x-default">{escaped_title}</rdf:li>
        </rdf:Alt>
      </dc:title>
      <xmpMM:DocumentID>uuid:{doc_uuid}</xmpMM:DocumentID>
      <xmpMM:InstanceID>uuid:{instance_uuid}</xmpMM:InstanceID>
      <xmpMM:VersionID>1</xmpMM:VersionID>
      <xmpMM:RenditionClass>default</xmpMM:RenditionClass>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="r"?>"#
    )
}

/// Append a standards-compliant PDF §7.5.6 incremental update embedding a CMYK `GTS_PDFX`
/// `/OutputIntent` with `/DestOutputProfile`, PDF/X-4 XMP metadata stream, `/GTS_PDFXVersion`,
/// `/Trapped /False`, `/ModDate`, and deterministic trailer `/ID`.
pub(super) fn append_pdfx4_output_intent(
    mut pdf: Vec<u8>,
    icc_bytes: &[u8],
    intent_name: &str,
    title: &str,
) -> Result<Vec<u8>, TypesetError> {
    let startxref_pos = find_bytes_rpos(&pdf, b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("missing startxref in base PDF".to_owned()))?;
    let prev_xref = parse_pdf_usize_after(&pdf[startxref_pos..], b"startxref")
        .ok_or_else(|| TypesetError::PdfEncode("malformed startxref offset".to_owned()))?;
    let trailer_pos = find_bytes_rpos(&pdf[..startxref_pos], b"trailer")
        .ok_or_else(|| TypesetError::PdfEncode("missing trailer in base PDF".to_owned()))?;
    let trailer_dict = extract_balanced_dict(&pdf, trailer_pos)
        .ok_or_else(|| TypesetError::PdfEncode("malformed trailer dictionary".to_owned()))?
        .to_vec();

    let orig_size = parse_pdf_usize_after(&trailer_dict, b"/Size")
        .ok_or_else(|| TypesetError::PdfEncode("missing /Size in PDF trailer".to_owned()))?;
    let root_obj = parse_pdf_usize_after(&trailer_dict, b"/Root")
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root in PDF trailer".to_owned()))?;
    let existing_info_obj = parse_pdf_usize_after(&trailer_dict, b"/Info");

    // Preserve optional `/ID [...]` array from the original trailer, or derive deterministically.
    let id_clause: Vec<u8> = trailer_dict
        .windows(3)
        .position(|w| w == b"/ID")
        .and_then(|pos| {
            let rest = &trailer_dict[pos..];
            let open = rest.iter().position(|&b| b == b'[')?;
            let close = rest[open..].iter().position(|&b| b == b']')?;
            Some(rest[..=open + close].to_vec())
        })
        .unwrap_or_else(|| {
            let hex = hex_encode_upper(&deterministic_id_bytes(&pdf, 0x5044_4658_3449_4431));
            format!("/ID [<{hex}> <{hex}>]").into_bytes()
        });

    let raw_root_body = find_indirect_obj_dict(&pdf, prev_xref, root_obj)
        .ok_or_else(|| TypesetError::PdfEncode("missing /Root catalog object".to_owned()))?;
    let root_no_oi = strip_pdf_dict_entry(raw_root_body, b"/OutputIntents");
    let root_dict_body = strip_pdf_dict_entry(&root_no_oi, b"/Metadata");

    let existing_info_body = existing_info_obj
        .and_then(|num| find_indirect_obj_dict(&pdf, prev_xref, num))
        .map(|s| {
            let a = strip_pdf_dict_entry(s, b"/GTS_PDFXVersion");
            let b = strip_pdf_dict_entry(&a, b"/Trapped");
            strip_pdf_dict_entry(&b, b"/ModDate")
        });

    let doc_uuid = format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5044_4f43_4944));
    let instance_uuid = format_uuid_lower(deterministic_id_bytes(&pdf, 0x584d_5049_4e53_5431));
    let xmp_xml = build_pdfx4_xmp_metadata(title, &doc_uuid, &instance_uuid);

    let icc_obj = orig_size;
    let oi_obj = orig_size + 1;
    let meta_obj = orig_size + 2;
    let (info_obj, new_size) = match existing_info_obj {
        Some(num) => (num, orig_size + 3),
        None => (orig_size + 3, orig_size + 4),
    };

    if !pdf.ends_with(b"\n") {
        pdf.push(b'\n');
    }

    let mut offsets: Vec<(usize, usize)> = Vec::new();
    let escaped_intent = escape_pdf_literal(intent_name);

    // 1. Embedded 4-channel CMYK ICC profile stream (`/DestOutputProfile`).
    offsets.push((icc_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{icc_obj} 0 obj\n<< /N 4 /Length {} >>\nstream\n",
            icc_bytes.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(icc_bytes);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    // 2. PDF/X-4 `/OutputIntent` dictionary (`/S /GTS_PDFX`).
    offsets.push((oi_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{oi_obj} 0 obj\n<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier ({escaped_intent}) /OutputCondition ({escaped_intent}) /RegistryName (http://www.color.org) /Info ({escaped_intent}) /DestOutputProfile {icc_obj} 0 R >>\nendobj\n"
        )
        .as_bytes(),
    );

    // 3. Uncompressed XMP metadata stream carrying `pdfxid:GTS_PDFXVersion`, `pdf:Trapped`, and IDs.
    offsets.push((meta_obj, pdf.len()));
    pdf.extend_from_slice(
        format!(
            "{meta_obj} 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp_xml.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(xmp_xml.as_bytes());
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    // 4. Updated `/Info` dictionary carrying `/ModDate`, `/GTS_PDFXVersion (PDF/X-4)`, and `/Trapped /False`.
    offsets.push((info_obj, pdf.len()));
    pdf.extend_from_slice(format!("{info_obj} 0 obj\n<< ").as_bytes());
    if let Some(ref body) = existing_info_body {
        if !body.is_empty() {
            pdf.extend_from_slice(body);
            pdf.push(b' ');
        }
    } else {
        pdf.extend_from_slice(b"/Producer (sorane-typeset) ");
    }
    pdf.extend_from_slice(
        b"/ModDate (D:20260101000000Z) /GTS_PDFXVersion (PDF/X-4) /Trapped /False >>\nendobj\n",
    );

    // 5. Updated `/Catalog` object referencing `/Metadata` and `/OutputIntents`.
    offsets.push((root_obj, pdf.len()));
    pdf.extend_from_slice(format!("{root_obj} 0 obj\n<< ").as_bytes());
    pdf.extend_from_slice(&root_dict_body);
    pdf.extend_from_slice(
        format!(" /Metadata {meta_obj} 0 R /OutputIntents [{oi_obj} 0 R] >>\nendobj\n").as_bytes(),
    );

    // 6. Incremental `xref` table (sorted by object number) + trailer.
    offsets.sort_by_key(|&(num, _)| num);
    let new_xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n");
    for (obj_num, off) in offsets {
        pdf.extend_from_slice(format!("{obj_num} 1\n{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {new_size} /Root {root_obj} 0 R /Info {info_obj} 0 R /Prev {prev_xref} "
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&id_clause);
    pdf.extend_from_slice(format!(" >>\nstartxref\n{new_xref_offset}\n%%EOF\n").as_bytes());
    Ok(pdf)
}
