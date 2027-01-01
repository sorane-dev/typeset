// SPDX-License-Identifier: MIT OR Apache-2.0

//! Deterministic, zero-`unsafe` Pure Rust EPUB OCF ZIP container writer.
//!
//! Enforces EPUB 3.3 OCF ZIP container rules:
//! - The first entry is `mimetype` with exact payload `application/epub+zip`,
//!   stored uncompressed (`method = 0`) with zero extra field and no data descriptor.
//! - All subsequent entries use fixed DOS timestamps (`2026-01-01 00:00:00`) for
//!   byte-identical reproducible builds across native and WASM targets.
//! - Compressible text/XML/CSS/SVG entries use RFC 1951 DEFLATE (`method = 8`) via
//!   `miniz_oxide`, falling back to Stored (`method = 0`) when the payload is already
//!   compressed (PNG/JPEG/WebP/WOFF/WOFF2) or does not shrink.

use std::collections::BTreeSet;

use crate::TypesetError;

const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_END_OF_CENTRAL_DIR_SIG: u32 = 0x0605_4b50;

const ZIP_VERSION_NEEDED: u16 = 20; // 2.0 (DEFLATE + folders)
const ZIP_VERSION_MADE_BY: u16 = 0x0314; // UNIX (3) + spec 2.0 (20)
const ZIP_FLAG_UTF8: u16 = 0x0800;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

// Deterministic DOS timestamp: 2026-01-01 00:00:00 UTC
// Year offset from 1980: 46 << 9, Month: 1 << 5, Day: 1
const FIXED_DOS_TIME: u16 = 0x0000;
const FIXED_DOS_DATE: u16 = (46 << 9) | (1 << 5) | 1;

/// Maximum uncompressed size allowed across all entries in a single EPUB archive (256 MiB).
pub(crate) const MAX_EPUB_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
/// Maximum number of entries in a single EPUB archive.
const MAX_EPUB_ENTRIES: usize = 16_384;

/// Compute standard IEEE 802.3 CRC-32 checksum.
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[derive(Debug)]
struct CentralEntry {
    name: Vec<u8>,
    flags: u16,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

/// Builder for a deterministic EPUB OCF ZIP archive.
pub(crate) struct EpubZipWriter {
    buf: Vec<u8>,
    entries: Vec<CentralEntry>,
    seen_names: BTreeSet<String>,
    total_uncompressed: usize,
}

impl EpubZipWriter {
    /// Start a new EPUB ZIP archive with the mandatory uncompressed `mimetype` first entry.
    pub(crate) fn new() -> Result<Self, TypesetError> {
        let mut writer = Self {
            buf: Vec::with_capacity(64 * 1024),
            entries: Vec::new(),
            seen_names: BTreeSet::new(),
            total_uncompressed: 0,
        };
        writer.write_entry_raw("mimetype", b"application/epub+zip", false, 0)?;
        Ok(writer)
    }

    /// Add an entry to the archive.
    ///
    /// When `compress` is `true`, raw RFC 1951 DEFLATE is used if it produces fewer bytes
    /// than the raw input; otherwise Stored (`method = 0`) is used.
    pub(crate) fn add_entry(
        &mut self,
        path: &str,
        data: &[u8],
        compress: bool,
    ) -> Result<(), TypesetError> {
        validate_zip_path(path)?;
        self.write_entry_raw(path, data, compress, ZIP_FLAG_UTF8)
    }

    fn write_entry_raw(
        &mut self,
        path: &str,
        data: &[u8],
        compress: bool,
        flags: u16,
    ) -> Result<(), TypesetError> {
        if self.entries.len() >= MAX_EPUB_ENTRIES {
            return Err(TypesetError::EpubEncode(format!(
                "EPUB archive exceeds {MAX_EPUB_ENTRIES} entries"
            )));
        }
        if !self.seen_names.insert(path.to_ascii_lowercase()) {
            return Err(TypesetError::EpubEncode(format!(
                "duplicate EPUB archive entry: {path}"
            )));
        }
        let name_bytes = path.as_bytes();
        let entry_total = data
            .len()
            .checked_add(name_bytes.len())
            .ok_or_else(|| TypesetError::EpubEncode("EPUB archive size overflow".to_owned()))?;
        let next_total = self
            .total_uncompressed
            .checked_add(entry_total)
            .ok_or_else(|| TypesetError::EpubEncode("EPUB archive size overflow".to_owned()))?;
        if next_total > MAX_EPUB_ARCHIVE_BYTES {
            return Err(TypesetError::EpubEncode(format!(
                "EPUB archive exceeds {MAX_EPUB_ARCHIVE_BYTES} byte limit"
            )));
        }
        self.total_uncompressed = next_total;

        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| TypesetError::EpubEncode(format!("EPUB entry path too long: {path}")))?;
        let uncompressed_size = u32::try_from(data.len()).map_err(|_| {
            TypesetError::EpubEncode(format!("EPUB entry exceeds 4 GiB ZIP32 limit: {path}"))
        })?;
        let crc32 = crc32_ieee(data);

        let deflated_storage;
        let (method, payload): (u16, &[u8]) = if compress && data.len() > 32 {
            deflated_storage = miniz_oxide::deflate::compress_to_vec(data, 6);
            if deflated_storage.len() < data.len() {
                (METHOD_DEFLATED, deflated_storage.as_slice())
            } else {
                (METHOD_STORED, data)
            }
        } else {
            (METHOD_STORED, data)
        };

        let compressed_size = u32::try_from(payload.len()).map_err(|_| {
            TypesetError::EpubEncode(format!(
                "compressed EPUB entry exceeds 4 GiB ZIP32 limit: {path}"
            ))
        })?;
        let local_header_offset = u32::try_from(self.buf.len()).map_err(|_| {
            TypesetError::EpubEncode("EPUB archive exceeds 4 GiB ZIP32 offset limit".to_owned())
        })?;

        // Local file header (30 bytes + filename, 0 extra bytes).
        self.buf
            .extend_from_slice(&ZIP_LOCAL_FILE_HEADER_SIG.to_le_bytes());
        self.buf
            .extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
        self.buf.extend_from_slice(&flags.to_le_bytes());
        self.buf.extend_from_slice(&method.to_le_bytes());
        self.buf.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
        self.buf.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
        self.buf.extend_from_slice(&crc32.to_le_bytes());
        self.buf.extend_from_slice(&compressed_size.to_le_bytes());
        self.buf.extend_from_slice(&uncompressed_size.to_le_bytes());
        self.buf.extend_from_slice(&name_len.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra field length = 0
        self.buf.extend_from_slice(name_bytes);
        self.buf.extend_from_slice(payload);

        self.entries.push(CentralEntry {
            name: name_bytes.to_vec(),
            flags,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });
        Ok(())
    }

    /// Finalize the central directory and end-of-central-directory record, returning raw `.epub` bytes.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>, TypesetError> {
        let central_dir_offset = u32::try_from(self.buf.len()).map_err(|_| {
            TypesetError::EpubEncode("EPUB central directory offset exceeds ZIP32 limit".to_owned())
        })?;
        let entry_count = u16::try_from(self.entries.len()).map_err(|_| {
            TypesetError::EpubEncode("EPUB entry count exceeds ZIP32 limit".to_owned())
        })?;

        for entry in &self.entries {
            let name_len = entry.name.len() as u16;
            self.buf
                .extend_from_slice(&ZIP_CENTRAL_DIR_HEADER_SIG.to_le_bytes());
            self.buf
                .extend_from_slice(&ZIP_VERSION_MADE_BY.to_le_bytes());
            self.buf
                .extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
            self.buf.extend_from_slice(&entry.flags.to_le_bytes());
            self.buf.extend_from_slice(&entry.method.to_le_bytes());
            self.buf.extend_from_slice(&FIXED_DOS_TIME.to_le_bytes());
            self.buf.extend_from_slice(&FIXED_DOS_DATE.to_le_bytes());
            self.buf.extend_from_slice(&entry.crc32.to_le_bytes());
            self.buf
                .extend_from_slice(&entry.compressed_size.to_le_bytes());
            self.buf
                .extend_from_slice(&entry.uncompressed_size.to_le_bytes());
            self.buf.extend_from_slice(&name_len.to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number start
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            self.buf.extend_from_slice(&0x81a4_0000u32.to_le_bytes()); // external attrs (-rw-r--r--)
            self.buf
                .extend_from_slice(&entry.local_header_offset.to_le_bytes());
            self.buf.extend_from_slice(&entry.name);
        }

        let central_dir_size = u32::try_from(self.buf.len() - central_dir_offset as usize)
            .map_err(|_| {
                TypesetError::EpubEncode(
                    "EPUB central directory size exceeds ZIP32 limit".to_owned(),
                )
            })?;

        // End of central directory record (22 bytes).
        self.buf
            .extend_from_slice(&ZIP_END_OF_CENTRAL_DIR_SIG.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        self.buf.extend_from_slice(&entry_count.to_le_bytes());
        self.buf.extend_from_slice(&entry_count.to_le_bytes());
        self.buf.extend_from_slice(&central_dir_size.to_le_bytes());
        self.buf
            .extend_from_slice(&central_dir_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // zip comment len

        Ok(self.buf)
    }
}

fn validate_zip_path(path: &str) -> Result<(), TypesetError> {
    if path.is_empty()
        || path.len() > 1024
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
    {
        return Err(TypesetError::EpubEncode(format!(
            "invalid EPUB internal path: {path}"
        )));
    }
    if path.bytes().any(|b| {
        b <= 0x1F || b == 0x7F || matches!(b, b'"' | b'*' | b':' | b'<' | b'>' | b'?' | b'|')
    }) {
        return Err(TypesetError::EpubEncode(format!(
            "disallowed character in EPUB internal path: {path}"
        )));
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.ends_with('.') || seg.ends_with(' ') {
            return Err(TypesetError::EpubEncode(format!(
                "disallowed path segment in EPUB internal path: {path}"
            )));
        }
    }
    Ok(())
}

/// Return whether a media type benefits from DEFLATE compression inside an EPUB container.
pub(crate) fn should_compress_media_type(media_type: &str) -> bool {
    !matches!(
        media_type.to_ascii_lowercase().as_str(),
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "font/woff"
            | "font/woff2"
            | "application/font-woff"
            | "application/font-woff2"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_standard_check_value() {
        assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32_ieee(b"application/epub+zip"), 0x2cab_616f);
    }

    #[test]
    fn epub_zip_writes_uncompressed_mimetype_first_and_deflates_text() {
        let mut zip = EpubZipWriter::new().unwrap();
        let text = "Hello EPUB 3.3! ".repeat(50);
        zip.add_entry("OEBPS/hello.txt", text.as_bytes(), true)
            .unwrap();
        let bytes = zip.finish().unwrap();

        // First local file header must be `mimetype` stored uncompressed with 0 extra field.
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), METHOD_STORED);
        assert_eq!(u16::from_le_bytes([bytes[26], bytes[27]]), 8); // "mimetype".len()
        assert_eq!(u16::from_le_bytes([bytes[28], bytes[29]]), 0); // extra len = 0
        assert_eq!(&bytes[30..38], b"mimetype");
        assert_eq!(&bytes[38..58], b"application/epub+zip");

        // Second entry starts at offset 58 and uses DEFLATE.
        assert_eq!(&bytes[58..62], b"PK\x03\x04");
        assert_eq!(u16::from_le_bytes([bytes[66], bytes[67]]), METHOD_DEFLATED);
    }

    #[test]
    fn epub_zip_rejects_traversal_and_duplicate_paths() {
        let mut zip = EpubZipWriter::new().unwrap();
        assert!(zip.add_entry("../escape.txt", b"x", false).is_err());
        assert!(zip.add_entry("/abs.txt", b"x", false).is_err());
        assert!(zip.add_entry("OEBPS/a.txt", b"x", false).is_ok());
        assert!(zip.add_entry("OEBPS/a.txt", b"y", false).is_err());
    }
}
