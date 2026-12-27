// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust, zero-dependency Unicode Bidirectional Algorithm (UAX #9) subset for
//! `direction: rtl | ltr` and `unicode-bidi` (`embed` / `isolate` / `bidi-override` / `plaintext`).
//!
//! Designed for deterministic Native/WASM execution with zero heap overhead on pure-LTR paragraphs.

/// Simplified UAX #9 bidirectional character class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BidiClass {
    /// Left-to-Right strong character (Latin, CJK, Greek, Cyrillic, etc.).
    L,
    /// Right-to-Left strong character (Hebrew, etc.).
    R,
    /// Right-to-Left Arabic letter.
    AL,
    /// European number (`0`..=`9`).
    EN,
    /// Arabic-Indic / Extended Arabic-Indic digit.
    AN,
    /// European number separator (`+`, `-`).
    ES,
    /// European number terminator (`%`, `$`, etc.).
    ET,
    /// Common number separator (`,`, `.`, `:`, `/`).
    CS,
    /// Whitespace (` `, `\t`).
    WS,
    /// Other neutral (punctuation, symbols).
    ON,
}

impl BidiClass {
    /// Returns `true` if this class is a strong Right-to-Left letter (`R` or `AL`).
    pub const fn is_strong_rtl(self) -> bool {
        matches!(self, Self::R | Self::AL)
    }

    /// Returns `true` if this class is a strong Left-to-Right letter (`L`).
    pub const fn is_strong_ltr(self) -> bool {
        matches!(self, Self::L)
    }
}

/// Classify a Unicode scalar value into its UAX #9 bidirectional class.
pub fn classify_bidi_char(ch: char) -> BidiClass {
    let cp = ch as u32;
    match cp {
        // Explicit RTL scripts: Hebrew, Arabic, Syriac, Thaana, NKo, Samaritan, Mandaic, Presentation Forms
        0x0590..=0x05FF | 0x07C0..=0x085F | 0xFB1D..=0xFB4F => BidiClass::R,
        0x0660..=0x0669 | 0x06F0..=0x06F9 => BidiClass::AN,
        0x0600..=0x07BF | 0x0860..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => BidiClass::AL,
        // ASCII European digits
        0x0030..=0x0039 => BidiClass::EN,
        // Separators & terminators
        0x002B | 0x002D => BidiClass::ES,
        0x0023..=0x0025 | 0x00A2..=0x00A5 | 0x20AC => BidiClass::ET,
        0x002C | 0x002E | 0x002F | 0x003A | 0x00A0 => BidiClass::CS,
        // Whitespace
        0x0009 | 0x000C | 0x0020 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 => {
            BidiClass::WS
        }
        // Neutral ASCII & common punctuation/symbols
        0x0000..=0x002F
        | 0x003B..=0x0040
        | 0x005B..=0x0060
        | 0x007B..=0x007F
        | 0x00A1..=0x00BF
        | 0x200B..=0x206F
        | 0x2190..=0x27FF
        | 0x3001..=0x303F
        | 0xFE30..=0xFE6F
        | 0xFF01..=0xFF0F
        | 0xFF1A..=0xFF20
        | 0xFF3B..=0xFF40
        | 0xFF5B..=0xFF65 => BidiClass::ON,
        // All other alphabetic / CJK / ideographic scalars are strong LTR
        _ => BidiClass::L,
    }
}

/// Fast check returning `true` if `text` contains any strong RTL character (`R` or `AL`).
pub fn contains_rtl_char(text: &str) -> bool {
    text.chars().any(|c| classify_bidi_char(c).is_strong_rtl())
}

/// Detect the paragraph base direction from the first strong character (`unicode-bidi: plaintext`).
pub fn detect_first_strong_rtl(text: &str) -> Option<bool> {
    for ch in text.chars() {
        match classify_bidi_char(ch) {
            BidiClass::R | BidiClass::AL => return Some(true),
            BidiClass::L => return Some(false),
            _ => {}
        }
    }
    None
}

/// Return the UAX #9 mirrored counterpart of paired brackets and directional punctuation.
pub fn mirror_bidi_char(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        '⟨' => '⟩',
        '⟩' => '⟨',
        '（' => '）',
        '）' => '（',
        '「' => '」',
        '」' => '「',
        '『' => '』',
        '』' => '『',
        _ => ch,
    }
}

/// Mirror paired bracket characters in an odd-level (RTL) text slice.
pub fn apply_bidi_mirroring(text: &str) -> String {
    text.chars().map(mirror_bidi_char).collect()
}

/// Resolve UAX #9 embedding levels (`0` = LTR, `1` = RTL, `2` = LTR-in-RTL) per character of `text`.
///
/// If `override_rtl` is `Some(true)` (`bidi-override` with `direction: rtl`), all characters are
/// forced to level `1`; if `Some(false)`, all characters are forced to level `0`.
pub fn resolve_bidi_levels(text: &str, base_rtl: bool, override_rtl: Option<bool>) -> Vec<u8> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n == 0 {
        return Vec::new();
    }
    if let Some(force_rtl) = override_rtl {
        return vec![if force_rtl { 1 } else { 0 }; n];
    }
    let base_level: u8 = if base_rtl { 1 } else { 0 };
    let mut classes: Vec<BidiClass> = chars.iter().map(|&c| classify_bidi_char(c)).collect();

    // W2 & W3: AL -> R; EN preceded by AL -> AN.
    let mut last_strong = if base_rtl { BidiClass::R } else { BidiClass::L };
    for cls in &mut classes {
        match *cls {
            BidiClass::L | BidiClass::R | BidiClass::AL => last_strong = *cls,
            BidiClass::EN if last_strong == BidiClass::AL => *cls = BidiClass::AN,
            _ => {}
        }
    }
    for cls in &mut classes {
        if *cls == BidiClass::AL {
            *cls = BidiClass::R;
        }
    }

    // W4: single ES between ENs becomes EN; single CS between two ENs or two ANs becomes EN/AN.
    for i in 1..n.saturating_sub(1) {
        match classes[i] {
            BidiClass::ES if classes[i - 1] == BidiClass::EN && classes[i + 1] == BidiClass::EN => {
                classes[i] = BidiClass::EN;
            }
            BidiClass::CS if classes[i - 1] == BidiClass::EN && classes[i + 1] == BidiClass::EN => {
                classes[i] = BidiClass::EN;
            }
            BidiClass::CS if classes[i - 1] == BidiClass::AN && classes[i + 1] == BidiClass::AN => {
                classes[i] = BidiClass::AN;
            }
            _ => {}
        }
    }

    // W5: ET adjacent to EN becomes EN.
    for i in 0..n {
        if classes[i] == BidiClass::ET {
            let prev_en = i > 0 && classes[i - 1] == BidiClass::EN;
            let next_en = i + 1 < n && classes[i + 1] == BidiClass::EN;
            if prev_en || next_en {
                classes[i] = BidiClass::EN;
            }
        }
    }

    // W6: remaining separators/terminators become ON.
    for cls in &mut classes {
        if matches!(*cls, BidiClass::ES | BidiClass::ET | BidiClass::CS) {
            *cls = BidiClass::ON;
        }
    }

    // W7: EN after strong L becomes L.
    let mut last_strong_lr = if base_rtl { BidiClass::R } else { BidiClass::L };
    for cls in &mut classes {
        match *cls {
            BidiClass::L | BidiClass::R => last_strong_lr = *cls,
            BidiClass::EN if last_strong_lr == BidiClass::L => *cls = BidiClass::L,
            _ => {}
        }
    }

    // N1 & N2: resolve neutral/whitespace sequences between strong types (numbers count as R for N1).
    let strong_side = |c: BidiClass| -> Option<BidiClass> {
        match c {
            BidiClass::L => Some(BidiClass::L),
            BidiClass::R | BidiClass::EN | BidiClass::AN => Some(BidiClass::R),
            _ => None,
        }
    };
    let embed_dir = if base_rtl { BidiClass::R } else { BidiClass::L };
    let mut i = 0;
    while i < n {
        if strong_side(classes[i]).is_some() {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && strong_side(classes[i]).is_none() {
            i += 1;
        }
        let left_strong = if start > 0 {
            strong_side(classes[start - 1]).unwrap_or(embed_dir)
        } else {
            embed_dir
        };
        let right_strong = if i < n {
            strong_side(classes[i]).unwrap_or(embed_dir)
        } else {
            embed_dir
        };
        let resolved = if left_strong == right_strong {
            left_strong
        } else {
            embed_dir
        };
        for c in &mut classes[start..i] {
            *c = resolved;
        }
    }

    // I1 & I2: assign final embedding levels.
    let mut levels = vec![base_level; n];
    for (idx, &cls) in classes.iter().enumerate() {
        levels[idx] = if base_level.is_multiple_of(2) {
            match cls {
                BidiClass::R => base_level + 1,
                BidiClass::AN | BidiClass::EN => base_level + 2,
                _ => base_level,
            }
        } else {
            match cls {
                BidiClass::L | BidiClass::EN | BidiClass::AN => base_level + 1,
                _ => base_level,
            }
        };
    }
    levels
}

/// Split `text` into contiguous `(slice, bidi_level)` runs using [`resolve_bidi_levels`].
pub fn split_bidi_runs(text: &str, base_rtl: bool, override_rtl: Option<bool>) -> Vec<(&str, u8)> {
    if text.is_empty() {
        return Vec::new();
    }
    if !base_rtl && override_rtl.is_none() && !contains_rtl_char(text) {
        return vec![(text, 0)];
    }
    let levels = resolve_bidi_levels(text, base_rtl, override_rtl);
    let mut out = Vec::new();
    let mut run_start = 0usize;
    let mut cur_lvl = levels[0];
    for ((byte_idx, _ch), &lvl) in text.char_indices().zip(levels.iter()) {
        if lvl != cur_lvl {
            if byte_idx > run_start {
                out.push((&text[run_start..byte_idx], cur_lvl));
            }
            run_start = byte_idx;
            cur_lvl = lvl;
        }
    }
    if run_start < text.len() {
        out.push((&text[run_start..], cur_lvl));
    }
    out
}

/// Reorder a slice of logical line runs into visual left-to-right display order using UAX #9 Rule L2.
///
/// `levels` must have the same length as `items`.
pub fn reorder_visual_runs<T>(items: &mut [T], levels: &[u8]) {
    let n = items.len().min(levels.len());
    if n <= 1 {
        return;
    }
    let max_lvl = levels[..n].iter().copied().max().unwrap_or(0);
    if max_lvl == 0 {
        return;
    }
    let min_odd = levels[..n]
        .iter()
        .copied()
        .filter(|&l| l % 2 == 1)
        .min()
        .unwrap_or(max_lvl.saturating_add(1));
    let low = min_odd.min(max_lvl);
    if low == 0 {
        return;
    }
    for lvl in (low..=max_lvl).rev() {
        let mut i = 0;
        while i < n {
            if levels[i] >= lvl {
                let start = i;
                while i < n && levels[i] >= lvl {
                    i += 1;
                }
                items[start..i].reverse();
            } else {
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_rtl_paragraph_keeps_embedded_numbers_ltr_and_reorders_runs() {
        let text = "مرحبا 2026 عالم";
        let runs = split_bidi_runs(text, true, None);
        assert!(
            runs.len() >= 3,
            "expected RTL + EN + RTL runs, got {runs:?}"
        );
        assert_eq!(runs[0].1 % 2, 1, "first Arabic word must be odd (RTL)");
        let num_run = runs.iter().find(|(s, _)| s.contains("2026")).unwrap();
        assert_eq!(
            num_run.1 % 2,
            0,
            "embedded European number must be even (LTR)"
        );

        let mut labels: Vec<&str> = runs.iter().map(|(s, _)| s.trim()).collect();
        let lvls: Vec<u8> = runs.iter().map(|(_, l)| *l).collect();
        reorder_visual_runs(&mut labels, &lvls);
        // Visually left-to-right: last Arabic word appears on the left, first Arabic word on the right.
        assert_eq!(labels.first().copied(), Some("عالم"));
        assert_eq!(labels.last().copied(), Some("مرحبا"));
    }

    #[test]
    fn bidi_mirroring_flips_paired_brackets() {
        assert_eq!(apply_bidi_mirroring("(abc) [1]"), ")abc( ]1[");
    }

    #[test]
    fn bidi_override_forces_uniform_level() {
        let lvls = resolve_bidi_levels("Hello 123", true, Some(true));
        assert!(lvls.iter().all(|&l| l == 1));
    }
}
