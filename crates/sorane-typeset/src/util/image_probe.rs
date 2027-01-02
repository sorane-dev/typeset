// SPDX-License-Identifier: MIT OR Apache-2.0

//! Header-only raster image format, dimension, and color-space probing (PNG, JPEG, WebP).
//!
//! Shared between layout sizing (`layout`) and commercial offset preflight (`pdf::preflight`) so
//! format validation and dimension extraction never diverge.

use serde::Serialize;

/// Supported embedded raster image formats.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImageFormat {
    /// PNG bitmap.
    Png,
    /// JPEG bitmap.
    Jpeg,
    /// WebP bitmap.
    Webp,
}

/// Color space detected from a raster image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RasterColorSpace {
    Rgb,
    Gray,
    Cmyk,
}

/// Intrinsic pixel dimensions and color space extracted without full bitmap decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RasterImageInfo {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) color_space: RasterColorSpace,
}

/// Extract pixel dimensions and color space from PNG, JPEG, or WebP headers without full decode.
pub(crate) fn probe_raster_image(format: ImageFormat, data: &[u8]) -> Option<RasterImageInfo> {
    match format {
        ImageFormat::Png => probe_png(data),
        ImageFormat::Jpeg => probe_jpeg(data),
        ImageFormat::Webp => probe_webp(data),
    }
}

/// Convenience helper returning only intrinsic pixel `(width, height)`.
pub(crate) fn detect_raster_dimensions(data: &[u8], format: ImageFormat) -> Option<(u32, u32)> {
    probe_raster_image(format, data).map(|info| (info.width, info.height))
}

fn probe_png(data: &[u8]) -> Option<RasterImageInfo> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < 26 || &data[0..8] != SIG || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    let color_space = match data[25] {
        0 | 4 => RasterColorSpace::Gray,
        _ => RasterColorSpace::Rgb,
    };
    Some(RasterImageInfo {
        width,
        height,
        color_space,
    })
}

fn probe_jpeg(data: &[u8]) -> Option<RasterImageInfo> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 3 < data.len() {
        while i < data.len() && data[i] != 0xFF {
            i += 1;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if i + 1 >= data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 8 && i + 8 <= data.len() {
            let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            if width == 0 || height == 0 {
                return None;
            }
            let color_space = match data[i + 7] {
                1 => RasterColorSpace::Gray,
                4 => RasterColorSpace::Cmyk,
                _ => RasterColorSpace::Rgb,
            };
            return Some(RasterImageInfo {
                width,
                height,
                color_space,
            });
        }
        i += seg_len;
    }
    None
}

fn probe_webp(data: &[u8]) -> Option<RasterImageInfo> {
    if data.len() < 30 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    let (width, height) = match &data[12..16] {
        b"VP8 " if data.len() >= 30 => {
            let w = u32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3FFF);
            (w, h)
        }
        b"VP8L" if data.len() >= 25 && data[20] == 0x2F => {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            (w, h)
        }
        b"VP8X" if data.len() >= 30 => {
            let w = 1 + u32::from_le_bytes([data[24], data[25], data[26], 0]);
            let h = 1 + u32::from_le_bytes([data[27], data[28], data[29], 0]);
            (w, h)
        }
        _ => return None,
    };
    if width == 0 || height == 0 {
        return None;
    }
    Some(RasterImageInfo {
        width,
        height,
        color_space: RasterColorSpace::Rgb,
    })
}
