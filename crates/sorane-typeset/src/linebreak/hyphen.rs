// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust Liang automatic hyphenation (`hyphens: auto`).
//!
//! Implements Franklin M. Liang's classic pattern-matching algorithm with a deterministic
//! array-backed trie and zero external dependencies. The built-in English pattern table is
//! compiled only when the `hyphenation` Cargo feature is enabled so `--no-default-features`
//! compact WASM builds pay zero binary-size overhead.

use std::collections::BTreeMap;
#[cfg(feature = "hyphenation")]
use std::sync::OnceLock;

/// Minimum characters left on the first line before a hyphen (TeX `\lefthyphenmin`).
pub const DEFAULT_LEFT_MIN: usize = 2;
/// Minimum characters carried to the next line after a hyphen (TeX `\righthyphenmin`).
pub const DEFAULT_RIGHT_MIN: usize = 3;
/// Minimum alphabetic core length required to consider automatic hyphenation.
pub const MIN_WORD_LEN: usize = 5;

/// Deterministic Liang hyphenation trie.
#[derive(Debug, Clone)]
pub struct LiangHyphenator {
    nodes: Vec<TrieNode>,
    exceptions: BTreeMap<String, Vec<usize>>,
    left_min: usize,
    right_min: usize,
}

#[derive(Debug, Clone, Default)]
struct TrieNode {
    /// Deterministic sorted transitions (`byte` -> child index).
    children: Vec<(u8, usize)>,
    /// Optional pattern weights `(offset_from_pattern_start, priority_digit)`.
    values: Vec<(usize, u8)>,
}

impl LiangHyphenator {
    /// Build a hyphenator from Liang `.pat`-style pattern strings (e.g. `".hy3ph"`, `"4tion."`)
    /// and hyphen-delimited exception words (e.g. `"ty-pog-ra-phy"`).
    pub fn from_patterns(patterns: &[&str], exceptions: &[&str]) -> Self {
        let mut h = Self {
            nodes: vec![TrieNode::default()],
            exceptions: BTreeMap::new(),
            left_min: DEFAULT_LEFT_MIN,
            right_min: DEFAULT_RIGHT_MIN,
        };
        for &pat in patterns {
            h.insert_pattern(pat);
        }
        for &exc in exceptions {
            h.insert_exception(exc);
        }
        h
    }

    fn insert_pattern(&mut self, pat: &str) {
        let mut letters = Vec::with_capacity(pat.len());
        let mut values = Vec::new();
        for b in pat.bytes() {
            if b.is_ascii_digit() {
                values.push((letters.len(), b - b'0'));
            } else {
                letters.push(b.to_ascii_lowercase());
            }
        }
        if letters.is_empty() || values.is_empty() {
            return;
        }
        let mut cur = 0usize;
        for byte in letters {
            let next = match self.nodes[cur]
                .children
                .binary_search_by_key(&byte, |&(k, _)| k)
            {
                Ok(pos) => self.nodes[cur].children[pos].1,
                Err(pos) => {
                    let id = self.nodes.len();
                    self.nodes.push(TrieNode::default());
                    self.nodes[cur].children.insert(pos, (byte, id));
                    id
                }
            };
            cur = next;
        }
        for (off, val) in values {
            if let Some(existing) = self.nodes[cur].values.iter_mut().find(|(o, _)| *o == off) {
                existing.1 = existing.1.max(val);
            } else {
                self.nodes[cur].values.push((off, val));
            }
        }
    }

    fn insert_exception(&mut self, exc: &str) {
        let mut word = String::with_capacity(exc.len());
        let mut breaks = Vec::new();
        for ch in exc.chars() {
            if ch == '-' {
                if !word.is_empty() {
                    breaks.push(word.len());
                }
            } else {
                word.push(ch.to_ascii_lowercase());
            }
        }
        if !word.is_empty() {
            self.exceptions.insert(word, breaks);
        }
    }

    /// Return sorted byte offsets inside `token` where a hyphen break is permissible.
    ///
    /// Handles leading/trailing ASCII punctuation (e.g. `"(typography),"`), skips short words,
    /// all-caps acronyms, and tokens containing digits or non-ASCII characters.
    pub fn hyphenate(&self, token: &str) -> Vec<usize> {
        let bytes = token.as_bytes();
        let mut start = 0usize;
        let mut end = bytes.len();
        while start < end && bytes[start].is_ascii_punctuation() {
            start += 1;
        }
        while end > start && bytes[end - 1].is_ascii_punctuation() {
            end -= 1;
        }
        let core = &token[start..end];
        if core.len() < MIN_WORD_LEN || !core.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Vec::new();
        }
        // Skip ALL-CAPS acronyms (e.g. "HTTPS", "CJKV").
        if core.bytes().all(|b| b.is_ascii_uppercase()) {
            return Vec::new();
        }

        let lower = core.to_ascii_lowercase();
        if let Some(exc_breaks) = self.exceptions.get(&lower) {
            return exc_breaks
                .iter()
                .copied()
                .filter(|&pos| pos >= self.left_min && core.len() - pos >= self.right_min)
                .map(|pos| start + pos)
                .collect();
        }

        let mut padded = Vec::with_capacity(lower.len() + 2);
        padded.push(b'.');
        padded.extend_from_slice(lower.as_bytes());
        padded.push(b'.');

        let mut points = vec![0u8; padded.len() + 1];
        for i in 0..padded.len() {
            let mut cur = 0usize;
            for &byte in &padded[i..] {
                let Ok(pos) = self.nodes[cur]
                    .children
                    .binary_search_by_key(&byte, |&(k, _)| k)
                else {
                    break;
                };
                cur = self.nodes[cur].children[pos].1;
                for &(off, val) in &self.nodes[cur].values {
                    let target = i + off;
                    if target < points.len() && val > points[target] {
                        points[target] = val;
                    }
                }
            }
        }

        let mut out = Vec::new();
        // `padded[1..=core.len()]` corresponds to `core[0..core.len()]`.
        // A break at `core` byte index `k` corresponds to `points[k + 1]`.
        for k in self.left_min..=core.len().saturating_sub(self.right_min) {
            if points[k + 1] % 2 == 1 {
                out.push(start + k);
            }
        }
        out
    }
}

/// Return hyphenation byte offsets for an English/Latin token using the built-in Liang table.
///
/// Always returns an empty vector when the `hyphenation` Cargo feature is disabled.
pub fn hyphenate_word(token: &str) -> Vec<usize> {
    #[cfg(feature = "hyphenation")]
    {
        english_hyphenator().hyphenate(token)
    }
    #[cfg(not(feature = "hyphenation"))]
    {
        let _ = token;
        Vec::new()
    }
}

/// Returns `true` when the built-in Liang hyphenation dictionary is compiled in.
pub const fn is_builtin_hyphenation_enabled() -> bool {
    cfg!(feature = "hyphenation")
}

#[cfg(feature = "hyphenation")]
fn english_hyphenator() -> &'static LiangHyphenator {
    static EN: OnceLock<LiangHyphenator> = OnceLock::new();
    EN.get_or_init(|| LiangHyphenator::from_patterns(EN_PATTERNS, EN_EXCEPTIONS))
}

/// Clean-room MIT/Apache-2.0 English Liang hyphenation patterns (prefixes, suffixes,
/// syllable boundaries, consonant-cluster protectors, and vowel-consonant splits).
#[cfg(feature = "hyphenation")]
const EN_PATTERNS: &[&str] = &[
    // --- Common English prefixes ---
    ".anti3",
    ".auto3",
    ".bi3o",
    ".co3op",
    ".co3or",
    ".com3p",
    ".con3",
    ".coun3ter",
    ".de3c",
    ".de3f",
    ".de3g",
    ".de3l",
    ".de3m",
    ".de3n",
    ".de3p",
    ".de3r",
    ".de3s",
    ".de3t",
    ".de3v",
    ".dis3",
    ".en3",
    ".em3",
    ".ex3",
    ".extra3",
    ".fore3",
    ".hy3per",
    ".hy3po",
    ".im3",
    ".in3",
    ".in3ter",
    ".in3tra",
    ".in3tro",
    ".ma3cro",
    ".mi3cro",
    ".mid3",
    ".mis3",
    ".mo3no",
    ".mul3ti",
    ".non3",
    ".out3",
    ".over3",
    ".pa3ra",
    ".per3",
    ".po3ly",
    ".post3",
    ".pre3",
    ".pro3",
    ".pseu3do",
    ".re3a",
    ".re3c",
    ".re3d",
    ".re3f",
    ".re3g",
    ".re3l",
    ".re3m",
    ".re3n",
    ".re3p",
    ".re3s",
    ".re3t",
    ".re3v",
    ".se3mi",
    ".sub3",
    ".su3per",
    ".sym3",
    ".syn3",
    ".tele3",
    ".trans3",
    ".ul3tra",
    ".un3",
    ".un3der",
    ".up3",
    // --- Common English suffixes ---
    "3a3ble.",
    "3a3bly.",
    "3al.",
    "3al3ly.",
    "3ance.",
    "3an3ces.",
    "3ant.",
    "3a3ry.",
    "3a3tion.",
    "3a3tions.",
    "3a3tive.",
    "3cal.",
    "3cal3ly.",
    "3cious.",
    "3crat.",
    "3cra3cy.",
    "3dom.",
    "3ence.",
    "3en3ces.",
    "3ent.",
    "3e3ry.",
    "3ful.",
    "3ful3ly.",
    "3gram.",
    "3graph.",
    "3gra3phy.",
    "3hood.",
    "3i3ble.",
    "3i3bly.",
    "3i3cal.",
    "3i3cian.",
    "3i3fy.",
    "3ing.",
    "3ings.",
    "3ion.",
    "3ions.",
    "3i3ous.",
    "3ish.",
    "3ism.",
    "3ist.",
    "3i3ty.",
    "3i3ties.",
    "3ive.",
    "3ive3ly.",
    "3i3za3tion.",
    "3ize.",
    "3less.",
    "3less3ly.",
    "3like.",
    "3lo3gy.",
    "3lo3gies.",
    "3ment.",
    "3ments.",
    "3men3tal.",
    "3me3try.",
    "3ness.",
    "3no3my.",
    "3o3ry.",
    "3ous.",
    "3ous3ly.",
    "3ship.",
    "3sion.",
    "3sions.",
    "3some.",
    "3tion.",
    "3tions.",
    "3tive.",
    "3ture.",
    "3tures.",
    "3ward.",
    "3wards.",
    "3wise.",
    "3work.",
    // --- Protect unbreakable digraphs & onset clusters (even numbers suppress splits) ---
    "4c4h",
    "4s4h",
    "4t4h",
    "4p4h",
    "4w4h",
    "4g4h",
    "4q4u",
    "4c4k",
    "4n4g",
    "4n4k",
    "4t4r",
    "4d4r",
    "4b4r",
    "4c4r",
    "4f4r",
    "4g4r",
    "4p4r",
    "4b4l",
    "4c4l",
    "4f4l",
    "4g4l",
    "4p4l",
    "4s4l",
    "4s4m",
    "4s4n",
    "4s4p",
    "4s4t",
    "4s4w",
    "4t4w",
    "4w4r",
    "4s4t4r",
    "4s4p4r",
    "4s4c4r",
    "4s4p4l",
    "4t4h4r",
    "4c4h4r",
    // --- Protect vowel digraphs / diphthongs ---
    "4a4e",
    "4a4i",
    "4a4o",
    "4a4u",
    "4e4a",
    "4e4e",
    "4e4i",
    "4e4o",
    "4e4u",
    "4i4e",
    "4o4a",
    "4o4i",
    "4o4o",
    "4o4u",
    "4u4a",
    "4u4e",
    "4u4i",
    "4u4o",
    "4o4y",
    "4a4y",
    "4e4y",
    // --- Protect silent trailing -e and short endings ---
    "4e.",
    "4ed.",
    "4es.",
    "4er.",
    "4ly.",
    "4s.",
    // --- Double consonant VC-CV splits (weight 5 overrides cluster defaults) ---
    "b5b",
    "c5c",
    "d5d",
    "f5f",
    "g5g",
    "l5l",
    "m5m",
    "n5n",
    "p5p",
    "r5r",
    "s5s",
    "t5t",
    "z5z",
    // --- Common medial consonant-consonant syllable boundaries (VC-CV) ---
    "b3d",
    "b3j",
    "b3m",
    "b3n",
    "b3s",
    "b3t",
    "b3v",
    "c3b",
    "c3d",
    "c3f",
    "c3g",
    "c3m",
    "c3n",
    "c3p",
    "c3s",
    "c3t",
    "d3b",
    "d3c",
    "d3f",
    "d3g",
    "d3j",
    "d3k",
    "d3l",
    "d3m",
    "d3n",
    "d3p",
    "d3s",
    "d3t",
    "d3v",
    "d3w",
    "f3b",
    "f3c",
    "f3d",
    "f3g",
    "f3m",
    "f3n",
    "f3p",
    "f3s",
    "f3t",
    "g3b",
    "g3c",
    "g3d",
    "g3f",
    "g3m",
    "g3n",
    "g3p",
    "g3s",
    "g3t",
    "k3b",
    "k3c",
    "k3d",
    "k3f",
    "k3g",
    "k3l",
    "k3m",
    "k3n",
    "k3p",
    "k3s",
    "k3t",
    "k3w",
    "l3b",
    "l3c",
    "l3d",
    "l3f",
    "l3g",
    "l3j",
    "l3k",
    "l3m",
    "l3n",
    "l3p",
    "l3s",
    "l3t",
    "l3v",
    "l3w",
    "m3b",
    "m3c",
    "m3d",
    "m3f",
    "m3g",
    "m3l",
    "m3n",
    "m3p",
    "m3s",
    "m3t",
    "m3v",
    "n3b",
    "n3c",
    "n3d",
    "n3f",
    "n3g",
    "n3j",
    "n3k",
    "n3l",
    "n3m",
    "n3p",
    "n3q",
    "n3s",
    "n3t",
    "n3v",
    "n3w",
    "n3z",
    "p3b",
    "p3c",
    "p3d",
    "p3f",
    "p3g",
    "p3m",
    "p3n",
    "p3s",
    "p3t",
    "p3v",
    "r3b",
    "r3c",
    "r3d",
    "r3f",
    "r3g",
    "r3j",
    "r3k",
    "r3l",
    "r3m",
    "r3n",
    "r3p",
    "r3q",
    "r3s",
    "r3t",
    "r3v",
    "r3w",
    "r3z",
    "s3b",
    "s3c",
    "s3d",
    "s3f",
    "s3g",
    "s3k",
    "s3m",
    "s3n",
    "s3p",
    "s3q",
    "s3t",
    "s3v",
    "t3b",
    "t3c",
    "t3d",
    "t3f",
    "t3g",
    "t3l",
    "t3m",
    "t3n",
    "t3p",
    "t3s",
    "t3v",
    "v3b",
    "v3c",
    "v3d",
    "v3l",
    "v3m",
    "v3n",
    "v3s",
    "v3t",
    "x3c",
    "x3p",
    "x3t",
    // --- General V-CV open-syllable split (weight 1, overridden by any 2/4 protector) ---
    "a1b",
    "a1c",
    "a1d",
    "a1f",
    "a1g",
    "a1l",
    "a1m",
    "a1n",
    "a1p",
    "a1r",
    "a1s",
    "a1t",
    "a1v",
    "a1z",
    "e1b",
    "e1c",
    "e1d",
    "e1f",
    "e1g",
    "e1l",
    "e1m",
    "e1n",
    "e1p",
    "e1r",
    "e1s",
    "e1t",
    "e1v",
    "e1z",
    "i1b",
    "i1c",
    "i1d",
    "i1f",
    "i1g",
    "i1l",
    "i1m",
    "i1n",
    "i1p",
    "i1r",
    "i1s",
    "i1t",
    "i1v",
    "i1z",
    "o1b",
    "o1c",
    "o1d",
    "o1f",
    "o1g",
    "o1l",
    "o1m",
    "o1n",
    "o1p",
    "o1r",
    "o1s",
    "o1t",
    "o1v",
    "o1z",
    "u1b",
    "u1c",
    "u1d",
    "u1f",
    "u1g",
    "u1l",
    "u1m",
    "u1n",
    "u1p",
    "u1r",
    "u1s",
    "u1t",
    "u1v",
    "u1z",
    // --- Prevent splitting right before single trailing consonant + silent e ---
    "2b2e.",
    "2c2e.",
    "2d2e.",
    "2f2e.",
    "2g2e.",
    "2k2e.",
    "2l2e.",
    "2m2e.",
    "2n2e.",
    "2p2e.",
    "2r2e.",
    "2s2e.",
    "2t2e.",
    "2v2e.",
    "2z2e.",
    // --- Prevent splitting after initial 1-letter prefixes ---
    ".a4",
    ".e4",
    ".i4",
    ".o4",
    ".u4",
];

/// High-frequency publishing, academic, and technical exceptions (exact TeX/dictionary breaks).
#[cfg(feature = "hyphenation")]
const EN_EXCEPTIONS: &[&str] = &[
    "al-go-rithm",
    "al-go-rithms",
    "ar-chi-tec-ture",
    "as-so-ci-ate",
    "as-so-ci-ated",
    "bib-li-og-ra-phy",
    "char-ac-ter",
    "char-ac-ters",
    "com-po-si-tion",
    "con-fig-u-ra-tion",
    "de-ter-min-is-tic",
    "dic-tio-nary",
    "doc-u-ment",
    "doc-u-ments",
    "doc-u-men-ta-tion",
    "en-vi-ron-ment",
    "hy-phen-ate",
    "hy-phen-ated",
    "hy-phen-a-tion",
    "im-ple-men-ta-tion",
    "in-ter-na-tion-al",
    "jus-ti-fi-ca-tion",
    "knuth",
    "man-u-script",
    "math-e-mat-ics",
    "op-ti-mi-za-tion",
    "pa-gi-na-tion",
    "para-graph",
    "para-graphs",
    "pro-gram-ming",
    "proj-ect",
    "proj-ects",
    "pub-lish-ing",
    "rec-ord",
    "rep-re-sen-ta-tion",
    "spec-i-fi-ca-tion",
    "ta-ble",
    "type-set",
    "type-set-ter",
    "type-set-ting",
    "ty-pog-ra-phy",
    "ty-po-graph-ic",
    "ty-po-graph-i-cal",
    "un-der-stand-ing",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liang_trie_applies_custom_patterns_deterministically() {
        let h = LiangHyphenator::from_patterns(&["hy3phen", "phen3a", "a3tion."], &[]);
        assert_eq!(h.hyphenate("hyphenation"), vec![2, 6, 7]);
        assert_eq!(h.hyphenate("(hyphenation),"), vec![3, 7, 8]);
        assert!(h.hyphenate("HTTP").is_empty());
        assert!(h.hyphenate("rust").is_empty());
    }

    #[cfg(feature = "hyphenation")]
    #[test]
    fn builtin_english_hyphenator_splits_long_words_and_preserves_short() {
        assert_eq!(hyphenate_word("typography"), vec![2, 5, 7]);
        assert_eq!(hyphenate_word("hyphenation"), vec![2, 6, 7]);
        assert_eq!(hyphenate_word("algorithm"), vec![2, 4]);
        assert!(!hyphenate_word("internationalization").is_empty());
        assert!(!hyphenate_word("implementation").is_empty());
        assert!(hyphenate_word("code").is_empty());
        assert!(hyphenate_word("WASM").is_empty());
        assert!(hyphenate_word("日本語").is_empty());
    }
}
