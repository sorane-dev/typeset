// SPDX-License-Identifier: MIT OR Apache-2.0

//! Japanese typography primitives: IVS cluster grouping, UAX #50 vertical orientation,
//! JLREQ kinsoku shori, hanging punctuation, and emphasis mark resolution.

use serde::Serialize;

use crate::style::{HangingPunctuation, LineBreak, TextOrientation};

/// Return whether `ch` is a Unicode Variation Selector (SVS `U+FE00..=U+FE0F` or IVS `U+E0100..=U+E01EF`).
pub fn is_variation_selector(ch: char) -> bool {
    matches!(ch as u32, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

/// Return whether `ch` is a Japanese combining kana voiced/semi-voiced sound mark (`U+3099` / `U+309A`).
pub fn is_combining_kana_mark(ch: char) -> bool {
    matches!(ch, '\u{3099}' | '\u{309A}')
}

/// Return whether `ch` must stay attached to its preceding base character during font selection
/// and line breaking (SVS/IVS variation selectors and combining kana voiced/semi-voiced marks).
pub fn is_cluster_combining_mark(ch: char) -> bool {
    is_variation_selector(ch) || is_combining_kana_mark(ch)
}

/// One base scalar value paired with an optional trailing variation selector (SVS/IVS)
/// or Japanese combining kana sound mark (`U+3099`/`U+309A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphemeCluster<'a> {
    /// Base Unicode scalar value.
    pub base: char,
    /// Optional trailing variation selector (`U+FE00..=U+FE0F` or `U+E0100..=U+E01EF`).
    pub selector: Option<char>,
    /// Verbatim UTF-8 slice covering `base` and any attached combining marks/selector.
    pub slice: &'a str,
    /// Inclusive start byte offset in the source string.
    pub byte_start: usize,
    /// Exclusive end byte offset in the source string.
    pub byte_end: usize,
}

/// Group `text` into atomic base + trailing variation-selector / combining-kana-mark clusters.
///
/// Prevents IVS sequences (`葛\u{E0100}`, `渡邉\u{E0100}`) and NFD voiced/semi-voiced kana
/// (`か\u{309A}`, `う\u{3099}`) from being split during font fallback selection or line breaking.
///
/// # Examples
///
/// ```
/// use sorane_typeset::ja::iter_ivs_clusters;
///
/// let clusters = iter_ivs_clusters("葛\u{E0100}飾区");
/// assert_eq!(clusters.len(), 3);
/// assert_eq!(clusters[0].base, '葛');
/// assert_eq!(clusters[0].selector, Some('\u{E0100}'));
/// ```
pub fn iter_ivs_clusters(text: &str) -> Vec<GraphemeCluster<'_>> {
    let mut out = Vec::new();
    let mut iter = text.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        let mut end = start + ch.len_utf8();
        let mut selector = None;
        while let Some(&(_, next_ch)) = iter.peek() {
            if !is_cluster_combining_mark(next_ch) {
                break;
            }
            if selector.is_none() && is_variation_selector(next_ch) {
                selector = Some(next_ch);
            }
            end += next_ch.len_utf8();
            iter.next();
        }
        out.push(GraphemeCluster {
            base: ch,
            selector,
            slice: &text[start..end],
            byte_start: start,
            byte_end: end,
        });
    }
    out
}

/// Simplified UAX #50 vertical glyph orientation classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum VerticalOrientation {
    /// Glyph renders upright with no substitution (`U`).
    Upright,
    /// Glyph renders upright using OpenType `vert` GSUB substitution (`Tu` / `Tr`).
    TransformedUpright,
    /// Glyph rotates 90 degrees clockwise sideways (`R`).
    Rotated,
}

/// Classify `ch` according to UAX #50 and CSS `text-orientation`.
pub fn vertical_orientation(ch: char, mode: TextOrientation) -> VerticalOrientation {
    match mode {
        TextOrientation::Sideways => return VerticalOrientation::Rotated,
        TextOrientation::Upright => return VerticalOrientation::Upright,
        TextOrientation::Mixed => {}
    }

    if is_transformed_upright(ch) {
        return VerticalOrientation::TransformedUpright;
    }

    let cp = ch as u32;
    let is_upright = matches!(
        cp,
        0x2016
            | 0x2020..=0x2021
            | 0x2030
            | 0x203B..=0x203C
            | 0x2042
            | 0x2047..=0x2049
            | 0x2100..=0x214F
            | 0x2160..=0x2188
            | 0x2460..=0x24FF
            | 0x25A0..=0x25FF
            | 0x2600..=0x26FF
            | 0x2700..=0x27BF
            | 0x2E80..=0x303F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3200..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F100..=0x1F2FF
            | 0x20000..=0x323AF
    );

    if is_upright {
        VerticalOrientation::Upright
    } else {
        VerticalOrientation::Rotated
    }
}

fn is_transformed_upright(ch: char) -> bool {
    matches!(
        ch,
        '「' | '」'
            | '『'
            | '』'
            | '（'
            | '）'
            | '［'
            | '］'
            | '｛'
            | '｝'
            | '〈'
            | '〉'
            | '《'
            | '》'
            | '【'
            | '】'
            | '〔'
            | '〕'
            | '〖'
            | '〗'
            | '〘'
            | '〙'
            | '〚'
            | '〛'
            | '〝'
            | '〞'
            | '〟'
            | '、'
            | '。'
            | '，'
            | '．'
            | '・'
            | '：'
            | '；'
            | 'ー'
            | '〜'
            | '～'
            | '…'
            | '‥'
            | '―'
            | '—'
            | '–'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ヮ'
            | 'ヵ'
            | 'ヶ'
    )
}

/// Return `true` for UAX #50 `Tr` (Transformed-Rotated) characters whose vertical presentation
/// uses OpenType `vert` GSUB substitution when available, and falls back to 90° clockwise rotation
/// when the font lacks a `vert` glyph substitution.
pub fn is_uax50_transformed_rotated(ch: char) -> bool {
    matches!(
        ch,
        '「' | '」'
            | '『'
            | '』'
            | '（'
            | '）'
            | '［'
            | '］'
            | '｛'
            | '｝'
            | '〈'
            | '〉'
            | '《'
            | '》'
            | '【'
            | '】'
            | '〔'
            | '〕'
            | '〖'
            | '〗'
            | '〘'
            | '〙'
            | '〚'
            | '〛'
            | '：'
            | '；'
            | 'ー'
            | '〜'
            | '～'
            | '…'
            | '‥'
            | '―'
            | '—'
            | '–'
            | '－'
            | '＝'
    )
}

/// Return whether `ch` is prohibited at the start of a line (行頭禁則 / JLREQ cl-02..cl-05, cl-09..cl-11, cl-13, etc.).
pub fn is_kinsoku_no_start(ch: char, mode: LineBreak) -> bool {
    if mode == LineBreak::Anywhere {
        return false;
    }
    let cls = classify_jlreq_detailed(ch);
    if matches!(
        cls,
        JlreqDetailedClass::ClosingBracket
            | JlreqDetailedClass::Comma
            | JlreqDetailedClass::Period
            | JlreqDetailedClass::DividedPunctuation
            | JlreqDetailedClass::Postfix
    ) || ")]},.;:!?'’”｣".contains(ch)
    {
        return true;
    }
    if mode == LineBreak::Loose {
        return false;
    }
    if matches!(
        cls,
        JlreqDetailedClass::MiddleDot
            | JlreqDetailedClass::IterationMark
            | JlreqDetailedClass::ProlongedSound
    ) || ch == '･'
    {
        return true;
    }
    mode != LineBreak::Normal
        && (cls == JlreqDetailedClass::SmallKana || "ｧｨｩｪｫｯｬｭｮ‐゠〜～".contains(ch))
}

/// Return whether `ch` is prohibited at the end of a line (行末禁則 / JLREQ cl-01 opening brackets & cl-12 prefixes).
pub fn is_kinsoku_no_end(ch: char) -> bool {
    matches!(
        classify_jlreq_detailed(ch),
        JlreqDetailedClass::OpeningBracket | JlreqDetailedClass::Prefix
    ) || "([{‘“｢".contains(ch)
}

fn is_numeric_digit(ch: char) -> bool {
    ch.is_ascii_digit() || matches!(ch, '０'..='９')
}

/// Return whether `(prev, next)` is an inseparable JLREQ pair (分離禁止文字 + 前置/後置記号・単位と数字).
pub fn is_inseparable_pair(prev: char, next: char) -> bool {
    (matches!(prev, '０'..='９') && matches!(next, '０'..='９'))
        || (classify_jlreq_detailed(prev) == JlreqDetailedClass::Prefix && is_numeric_digit(next))
        || (is_numeric_digit(prev)
            && matches!(
                classify_jlreq_detailed(next),
                JlreqDetailedClass::Postfix | JlreqDetailedClass::UnitSymbol
            ))
        || matches!(
            (prev, next),
            ('…', '…') | ('‥', '‥') | ('―', '―') | ('—', '—') | ('〳', '〵') | ('〴', '〵')
        )
}

/// Return whether leading opening punctuation `ch` may hang past the line start under `policy` (`hanging-punctuation: first`).
pub fn is_hanging_punctuation_start(ch: char, policy: HangingPunctuation) -> bool {
    policy.hangs_first()
        && (classify_jlreq(ch) == JlreqCharClass::OpeningBracket
            || matches!(ch, '‘' | '“' | '(' | '[' | '{' | '"' | '\''))
}

/// Return whether trailing punctuation `ch` may hang past the line end under `policy`.
pub fn is_hanging_punctuation_end(ch: char, policy: HangingPunctuation) -> bool {
    if policy.hangs_end() && matches!(ch, '、' | '。' | '，' | '．') {
        return true;
    }
    if policy.hangs_last()
        && (matches!(ch, '、' | '。' | '，' | '．' | '’' | '”' | ')' | ']' | '}')
            || classify_jlreq(ch) == JlreqCharClass::ClosingBracket)
    {
        return true;
    }
    false
}

/// Optical margin protrusion factor (`0.0..=1.0` of glyph advance) for a horizontal line-end
/// character under `hanging-punctuation` (`allow-end` / `force-end` / `last`).
pub fn horizontal_optical_end_hang_factor(
    ch: char,
    policy: HangingPunctuation,
    is_last_line: bool,
) -> f32 {
    if is_hanging_punctuation_end(ch, policy) {
        if !is_last_line && policy.hangs_last() && !policy.hangs_end() {
            return 0.0;
        }
        return 1.0;
    }
    if policy.hangs_end() {
        return match ch {
            '.' | ',' | '-' | '\u{2010}' | '\u{2013}' | '\u{2014}' => 0.75,
            ';' | ':' | '’' | '”' | '\'' | '"' => 0.5,
            _ => 0.0,
        };
    }
    if is_last_line && policy.hangs_last() {
        return match ch {
            '’' | '”' | ')' | ']' | '}' | '"' | '\'' | '.' | ',' => 0.75,
            _ => 0.0,
        };
    }
    0.0
}

/// Optical margin protrusion factor (`0.0..=1.0` of glyph advance) for a horizontal line-start
/// character under `hanging-punctuation: first`.
pub fn horizontal_optical_start_hang_factor(ch: char, policy: HangingPunctuation) -> f32 {
    if !is_hanging_punctuation_start(ch, policy) {
        return 0.0;
    }
    if classify_jlreq(ch) == JlreqCharClass::OpeningBracket {
        return 0.5;
    }
    match ch {
        '“' | '‘' | '"' | '\'' => 0.75,
        '(' | '[' | '{' => 0.5,
        _ => 0.0,
    }
}

/// JLREQ character class used for consecutive punctuation compression (約物詰め)
/// and CJK-Latin spacing (和欧間アキ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JlreqCharClass {
    /// Opening brackets (`「『（［｛〈《【〔〖〘〚`).
    OpeningBracket,
    /// Closing brackets (`」』）］｝〉》】〕〗〙〛`).
    ClosingBracket,
    /// Comma / period fullwidth punctuation (`、。，．`).
    CommaPeriod,
    /// Centered dot / colon / semicolon (`・：；`).
    MiddleDot,
    /// Hiragana, Katakana, CJK ideographs, and iteration marks.
    FullwidthIdeograph,
    /// Latin, digits, symbols, whitespace, or other characters.
    Other,
}

/// Detailed W3C JLREQ Appendix A character classes (`cl-01`–`cl-26`) used for
/// divided-punctuation spacing (§3.1.7), prefix/postfix/unit inseparability, push-in compression
/// budgets (§3.8.2–§3.8.3), and priority justification tiers (§3.8.4).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JlreqDetailedClass {
    /// Opening brackets (`cl-01`: `「『（［｛〈《【〔〖〘〚〝`).
    OpeningBracket,
    /// Closing brackets (`cl-02`: `」』）］｝〉》】〕〗〙〛〟〞`).
    ClosingBracket,
    /// Divided punctuation (`cl-04`: `！？‼⁇⁈⁉`).
    DividedPunctuation,
    /// Middle dots (`cl-05`: `・：；`).
    MiddleDot,
    /// Full stops (`cl-06`: `。．`).
    Period,
    /// Commas (`cl-07`: `、，`).
    Comma,
    /// Inseparable characters (`cl-08`: `…‥―—〳〴〵`).
    Inseparable,
    /// Iteration marks (`cl-09`: `々〻ゝゞヽヾ`).
    IterationMark,
    /// Prolonged sound mark (`cl-10`: `ーｰ`).
    ProlongedSound,
    /// Small kana (`cl-11`: `ぁぃぅぇぉっゃゅょゎ...`).
    SmallKana,
    /// Prefix abbreviations (`cl-12`: `￥¥＄$£€＃№〒`).
    Prefix,
    /// Postfix abbreviations (`cl-13`: `％%‰℃℉°′″¢`).
    Postfix,
    /// Ideographic fullwidth space (`cl-14`: `U+3000`).
    IdeographicSpace,
    /// Fullwidth ideographs and normal kana (`cl-15`/`cl-16`/`cl-19`).
    FullwidthIdeograph,
    /// Grouped fullwidth numbers (`cl-24`: `０`–`９`).
    GroupedNumber,
    /// Unit symbols (`cl-25`: `㎡㎢㎝㎜㎞㎏㎎㎖㎗㎘㏄㎐㎑㎒㎓`).
    UnitSymbol,
    /// Western word space (`cl-26`: ASCII space `U+0020`).
    WesternSpace,
    /// ASCII / Latin alphanumeric words (`cl-27`).
    Western,
    /// Other characters.
    Other,
}

/// Classify `ch` into [`JlreqDetailedClass`] per W3C JLREQ Appendix A.
pub fn classify_jlreq_detailed(ch: char) -> JlreqDetailedClass {
    match ch {
        '「' | '『' | '（' | '［' | '｛' | '〈' | '《' | '【' | '〔' | '〖' | '〘' | '〚'
        | '〝' => JlreqDetailedClass::OpeningBracket,
        '」' | '』' | '）' | '］' | '｝' | '〉' | '》' | '】' | '〕' | '〗' | '〙' | '〛'
        | '〟' | '〞' => JlreqDetailedClass::ClosingBracket,
        '！' | '？' | '‼' | '⁇' | '⁈' | '⁉' => JlreqDetailedClass::DividedPunctuation,
        '・' | '：' | '；' => JlreqDetailedClass::MiddleDot,
        '。' | '．' => JlreqDetailedClass::Period,
        '、' | '，' => JlreqDetailedClass::Comma,
        '…' | '‥' | '―' | '—' | '〳' | '〴' | '〵' => JlreqDetailedClass::Inseparable,
        '々' | '〻' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' => JlreqDetailedClass::IterationMark,
        'ー' | 'ｰ' => JlreqDetailedClass::ProlongedSound,
        'ぁ'
        | 'ぃ'
        | 'ぅ'
        | 'ぇ'
        | 'ぉ'
        | 'っ'
        | 'ゃ'
        | 'ゅ'
        | 'ょ'
        | 'ゎ'
        | 'ゕ'
        | 'ゖ'
        | 'ァ'
        | 'ィ'
        | 'ゥ'
        | 'ェ'
        | 'ォ'
        | 'ッ'
        | 'ャ'
        | 'ュ'
        | 'ョ'
        | 'ヮ'
        | 'ヵ'
        | 'ヶ'
        | 'ㇰ'..='ㇿ' => JlreqDetailedClass::SmallKana,
        '￥' | '¥' | '＄' | '$' | '£' | '€' | '＃' | '№' | '〒' => {
            JlreqDetailedClass::Prefix
        }
        '％' | '%' | '‰' | '℃' | '℉' | '°' | '′' | '″' | '¢' => {
            JlreqDetailedClass::Postfix
        }
        '\u{3000}' => JlreqDetailedClass::IdeographicSpace,
        '０'..='９' => JlreqDetailedClass::GroupedNumber,
        '㎡' | '㎢' | '㎝' | '㎜' | '㎞' | '㎏' | '㎎' | '㎖' | '㎗' | '㎘' | '㏄' | '㎐'
        | '㎑' | '㎒' | '㎓' => JlreqDetailedClass::UnitSymbol,
        ' ' => JlreqDetailedClass::WesternSpace,
        _ => {
            let cp = ch as u32;
            if matches!(
                cp,
                0x3040..=0x309F
                    | 0x30A0..=0x30FF
                    | 0x31F0..=0x31FF
                    | 0x3400..=0x4DBF
                    | 0x4E00..=0x9FFF
                    | 0xF900..=0xFAFF
                    | 0x20000..=0x323AF
            ) {
                JlreqDetailedClass::FullwidthIdeograph
            } else if ch.is_ascii_alphanumeric() {
                JlreqDetailedClass::Western
            } else {
                JlreqDetailedClass::Other
            }
        }
    }
}

/// Classify `ch` into a simplified [`JlreqCharClass`].
pub fn classify_jlreq(ch: char) -> JlreqCharClass {
    match classify_jlreq_detailed(ch) {
        JlreqDetailedClass::OpeningBracket => JlreqCharClass::OpeningBracket,
        JlreqDetailedClass::ClosingBracket => JlreqCharClass::ClosingBracket,
        JlreqDetailedClass::Comma | JlreqDetailedClass::Period => JlreqCharClass::CommaPeriod,
        JlreqDetailedClass::MiddleDot => JlreqCharClass::MiddleDot,
        JlreqDetailedClass::FullwidthIdeograph
        | JlreqDetailedClass::SmallKana
        | JlreqDetailedClass::IterationMark
        | JlreqDetailedClass::ProlongedSound
        | JlreqDetailedClass::GroupedNumber
        | JlreqDetailedClass::UnitSymbol => JlreqCharClass::FullwidthIdeograph,
        _ => JlreqCharClass::Other,
    }
}

/// Return consecutive-punctuation compression in `em` units per JLREQ §3.1.4.
///
/// Negative values shorten the advance between `prev` and `next` (e.g. `-0.50` removes
/// a half-em gap between `」` and `「`).
pub fn vertical_yakumono_kerning_em(prev: char, next: char) -> f32 {
    use JlreqCharClass::{ClosingBracket, CommaPeriod, MiddleDot, OpeningBracket};
    match (classify_jlreq(prev), classify_jlreq(next)) {
        (ClosingBracket, CommaPeriod | OpeningBracket | ClosingBracket) => -0.50,
        (OpeningBracket, OpeningBracket) => -0.50,
        (CommaPeriod, OpeningBracket | ClosingBracket | MiddleDot) => -0.50,
        (MiddleDot, OpeningBracket) | (ClosingBracket, MiddleDot) => -0.50,
        _ => 0.0,
    }
}

/// Return automatic post-punctuation spacing in `em` units after divided punctuation
/// (`！` `？` `‼` `⁇` `⁈` `⁉`) per JLREQ §3.1.7.
///
/// - Followed by ideographs, kana, Western text, prefixes, or inseparable marks: `+1.0em` (全角アキ)
/// - Followed by an opening bracket (`「` etc., which already carries `0.5em` leading blank): `+0.5em`
/// - Followed by closing brackets, commas, periods, middle dots, divided punctuation, or whitespace
///   (including already-typed fullwidth space `U+3000`): `0.0em` (no double spacing)
pub fn jlreq_divided_punct_after_em(prev: char, next: char) -> f32 {
    use JlreqDetailedClass as C;
    if classify_jlreq_detailed(prev) != C::DividedPunctuation {
        return 0.0;
    }
    if next.is_whitespace() {
        return 0.0;
    }
    match classify_jlreq_detailed(next) {
        C::ClosingBracket
        | C::Comma
        | C::Period
        | C::MiddleDot
        | C::DividedPunctuation
        | C::IdeographicSpace
        | C::WesternSpace
        | C::Postfix
        | C::UnitSymbol => 0.0,
        C::OpeningBracket => 0.50,
        C::FullwidthIdeograph
        | C::SmallKana
        | C::IterationMark
        | C::ProlongedSound
        | C::GroupedNumber
        | C::Inseparable
        | C::Prefix
        | C::Western => 1.00,
        C::Other => 0.0,
    }
}

/// Return the built-in punctuation space `(shrink_after_prev_em, shrink_before_next_em)`
/// available for JLREQ §3.8.2–§3.8.3 push-in compression (追い込み処理) between `prev` and `next`.
///
/// Returns `(0.0, 0.0)` when the pair is already compressed by [`vertical_yakumono_kerning_em`]
/// so adjacent punctuation glyphs never double-compress or overlap.
pub fn jlreq_interior_shrink_em(prev: char, next: char) -> (f32, f32) {
    if vertical_yakumono_kerning_em(prev, next) < 0.0 {
        return (0.0, 0.0);
    }
    use JlreqDetailedClass as C;
    let pc = classify_jlreq_detailed(prev);
    let nc = classify_jlreq_detailed(next);
    let after_prev = match pc {
        // Comma, period, and closing brackets carry a 0.5em trailing blank.
        C::Comma | C::Period | C::ClosingBracket => 0.50,
        // Middle dots carry a 0.25em trailing blank.
        C::MiddleDot => 0.25,
        _ => 0.0,
    };
    let before_next = match nc {
        // Opening brackets carry a 0.5em leading blank.
        C::OpeningBracket => 0.50,
        // Middle dots carry a 0.25em leading blank (avoid double-counting middle-dot + middle-dot).
        C::MiddleDot if pc != C::MiddleDot => 0.25,
        _ => 0.0,
    };
    (after_prev, before_next)
}

/// Classify a character boundary `(prev, next)` into a JLREQ §3.8.4 justification expansion tier:
/// - `0`: locked (never expand: kinsoku boundaries, inseparable pairs, compressed yakumono, ASCII words)
/// - `1`: Priority 1 (Japanese-Western boundaries, punctuation built-in spaces, middle dots, divided punctuation)
/// - `2`: Priority 2 (normal ideograph/kana inter-character gaps, expanded only after Priority 1 reaches its cap)
pub fn jlreq_justification_gap_tier(prev: char, next: char) -> u8 {
    if is_kinsoku_no_end(prev)
        || is_kinsoku_no_start(next, LineBreak::Strict)
        || is_inseparable_pair(prev, next)
        || vertical_yakumono_kerning_em(prev, next) < 0.0
        || (prev.is_ascii_alphanumeric() && next.is_ascii_alphanumeric())
    {
        return 0;
    }
    use JlreqDetailedClass as C;
    let pc = classify_jlreq_detailed(prev);
    let nc = classify_jlreq_detailed(next);
    let is_ja = |c: C| {
        matches!(
            c,
            C::FullwidthIdeograph
                | C::SmallKana
                | C::IterationMark
                | C::ProlongedSound
                | C::GroupedNumber
                | C::UnitSymbol
        )
    };
    if matches!(
        pc,
        C::Comma | C::Period | C::ClosingBracket | C::MiddleDot | C::DividedPunctuation
    ) || matches!(nc, C::OpeningBracket | C::MiddleDot)
        || (is_ja(pc) && nc == C::Western)
        || (pc == C::Western && is_ja(nc))
    {
        return 1;
    }
    2
}

/// Return whether `ch` is a fullwidth opening bracket eligible for line-start half-width
/// kerning (行頭始め括弧半角起こし / JLREQ §3.1.5).
pub fn is_jlreq_opening_bracket(ch: char) -> bool {
    classify_jlreq(ch) == JlreqCharClass::OpeningBracket
}

/// Return the maximum ruby overhang allowed over adjacent base character `ch`, measured in
/// ruby-em units per JLREQ §3.3.3.
///
/// - Hiragana / Katakana / prolonged sound mark `'ー'`: `1.0` ruby-em (0.5 base-em)
/// - CJK ideographs / `'々'` / `'〻'`: `0.5` ruby-em (0.25 base-em)
/// - Punctuation, brackets, Latin, whitespace, etc.: `0.0` (no overhang)
pub fn ruby_overhang_limit_ruby_em(ch: char) -> f32 {
    let cp = ch as u32;
    if matches!(
        cp,
        0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF
    ) || ch == 'ー'
    {
        return 1.0;
    }
    if matches!(
        cp,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x323AF
    ) || matches!(ch, '々' | '〻')
    {
        return 0.5;
    }
    0.0
}

/// Resolve a CSS `text-emphasis` property value into an emphasis mark glyph character.
pub fn parse_emphasis_mark(raw: &str) -> Option<char> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    // Check quoted custom string mark (e.g. `"・"` or `'*'`).
    for quote in ['"', '\''] {
        if let Some(start) = trimmed.find(quote)
            && let Some(end) = trimmed[start + 1..].find(quote)
        {
            return trimmed[start + 1..start + 1 + end].chars().next();
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_open = lower.split_whitespace().any(|t| t == "open");
    if lower.contains("double-circle") {
        return Some(if is_open { '◎' } else { '◉' });
    }
    if lower.contains("triangle") {
        return Some(if is_open { '△' } else { '▲' });
    }
    if lower.contains("circle") {
        return Some(if is_open { '○' } else { '●' });
    }
    if lower.contains("dot") {
        return Some(if is_open { '◦' } else { '•' });
    }
    if lower.contains("sesame") {
        return Some(if is_open { '﹆' } else { '﹅' });
    }
    Some(if is_open { '﹆' } else { '﹅' })
}

/// Return `true` when `ch` must NOT receive a JLREQ §3.3.9 emphasis mark (圏点 / 傍点):
/// whitespace, control characters, opening/closing brackets, periods, commas, middle dots,
/// and divided punctuation (`！？`).
pub fn is_jlreq_emphasis_exempt(ch: char) -> bool {
    if ch.is_whitespace() || ch.is_control() {
        return true;
    }
    matches!(
        classify_jlreq_detailed(ch),
        JlreqDetailedClass::OpeningBracket
            | JlreqDetailedClass::ClosingBracket
            | JlreqDetailedClass::Period
            | JlreqDetailedClass::Comma
            | JlreqDetailedClass::MiddleDot
            | JlreqDetailedClass::DividedPunctuation
            | JlreqDetailedClass::IdeographicSpace
    )
}

/// Resolve an emphasis mark character to a glyph covered by `fonts`, falling back through
/// standard Japanese/Latin emphasis dot symbols when the requested mark is missing.
pub(crate) fn resolve_emphasis_glyph(ch: char, fonts: &crate::font::FontBundle) -> char {
    if let Some(fid) = fonts.select_font_for_char(ch, false, false)
        && fonts.covers_char(fid, ch)
    {
        return ch;
    }
    for fallback in ['・', '•', '●', '.'] {
        if let Some(fid) = fonts.select_font_for_char(fallback, false, false)
            && fonts.covers_char(fid, fallback)
        {
            return fallback;
        }
    }
    ch
}

/// Compute per-glyph-boundary JLREQ §3.8.4 justification tiers (`0` = locked, `1` = Priority 1
/// punctuation/autospace, `2` = Priority 2 ideograph/kana) across a sequence of shaped runs.
///
/// The returned vector has length `total_glyphs`, where entry `i` (`0..total_glyphs - 1`) is the
/// expansion tier for the gap immediately after glyph `i` (the last entry is always `0`).
pub(crate) fn justification_gap_tiers<'a>(
    runs: impl Iterator<Item = (&'a str, &'a [crate::font::ShapedGlyph])>,
) -> Vec<u8> {
    let mut tiers = Vec::new();
    let mut previous: Option<(usize, u32, Option<char>)> = None;
    for (ri, (text, glyphs)) in runs.enumerate() {
        for glyph in glyphs {
            let ch = text
                .get(glyph.cluster as usize..)
                .and_then(|s| s.chars().next());
            if let Some((run, cluster, prev)) = previous {
                let tier = if (run, cluster) != (ri, glyph.cluster)
                    && let (Some(a), Some(b)) = (prev, ch)
                {
                    jlreq_justification_gap_tier(a, b)
                } else {
                    0
                };
                tiers.push(tier);
            }
            previous = Some((ri, glyph.cluster, ch));
        }
    }
    if previous.is_some() {
        tiers.push(0);
    }
    tiers
}

/// Distribute `slack` across per-glyph expansion `tiers` (`0` = locked, `1` = Priority 1, `2` = Priority 2)
/// per JLREQ §3.8.4: expand Priority 1 gaps up to `tier1_cap_pt` first, and distribute any remaining
/// slack evenly across Priority 2 gaps (returning per-glyph delta and cumulative prefix shifts).
pub(crate) fn distribute_jlreq_justification(
    tiers: &[u8],
    slack: f32,
    tier1_cap_pt: f32,
) -> (Vec<f32>, Vec<f32>) {
    let n = tiers.len();
    let mut deltas = vec![0.0_f32; n];
    let mut prefix = vec![0.0_f32; n + 1];
    if n < 2 || slack <= 0.0 {
        return (deltas, prefix);
    }
    let t1_count = tiers.iter().filter(|&&t| t == 1).count();
    let t2_count = tiers.iter().filter(|&&t| t == 2).count();
    if t1_count == 0 && t2_count == 0 {
        return (deltas, prefix);
    }
    let mut remaining = slack;
    let t1_add = if t1_count > 0 {
        let desired = remaining / t1_count as f32;
        let capped = if t2_count > 0 {
            desired.min(tier1_cap_pt.max(0.0))
        } else {
            desired
        };
        remaining = (remaining - capped * t1_count as f32).max(0.0);
        capped
    } else {
        0.0
    };
    let t2_add = if t2_count > 0 && remaining > 0.0 {
        remaining / t2_count as f32
    } else {
        0.0
    };
    let mut cum = 0.0_f32;
    for (i, &tier) in tiers.iter().enumerate() {
        prefix[i] = cum;
        let add = match tier {
            1 => t1_add,
            2 => t2_add,
            _ => 0.0,
        };
        deltas[i] = add;
        cum += add;
    }
    prefix[n] = cum;
    (deltas, prefix)
}

/// Map a base hiragana character to its vowel row (`あ`/`い`/`う`/`え`/`お`) for prolonged sound (`ー`) expansion.
fn hiragana_vowel(ch: char) -> Option<char> {
    match ch {
        'あ' | 'ぁ' | 'か' | 'が' | 'さ' | 'ざ' | 'た' | 'だ' | 'な' | 'は' | 'ば' | 'ぱ'
        | 'ま' | 'や' | 'ゃ' | 'ら' | 'わ' | 'ゎ' | 'ゕ' => Some('あ'),
        'い' | 'ぃ' | 'き' | 'ぎ' | 'し' | 'じ' | 'ち' | 'ぢ' | 'に' | 'ひ' | 'び' | 'ぴ'
        | 'み' | 'り' | 'ゐ' => Some('い'),
        'う' | 'ぅ' | 'ゔ' | 'く' | 'ぐ' | 'す' | 'ず' | 'つ' | 'づ' | 'っ' | 'ぬ' | 'ふ'
        | 'ぶ' | 'ぷ' | 'む' | 'ゆ' | 'ゅ' | 'る' => Some('う'),
        'え' | 'ぇ' | 'け' | 'げ' | 'ゖ' | 'せ' | 'ぜ' | 'て' | 'で' | 'ね' | 'へ' | 'べ'
        | 'ぺ' | 'め' | 'れ' | 'ゑ' => Some('え'),
        'お' | 'ぉ' | 'こ' | 'ご' | 'そ' | 'ぞ' | 'と' | 'ど' | 'の' | 'ほ' | 'ぼ' | 'ぽ'
        | 'も' | 'よ' | 'ょ' | 'ろ' | 'を' => Some('お'),
        _ => None,
    }
}

/// Normalize a single hiragana character into `(primary_seion_kana, diacritic_rank)` per JIS X 4061
/// (`0` = seion, `1` = small kana, `2` = dakuon, `3` = handakuon).
fn normalize_hiragana_base(ch: char) -> (char, char) {
    match ch {
        'ぁ' => ('あ', '1'),
        'ぃ' => ('い', '1'),
        'ぅ' => ('う', '1'),
        'ぇ' => ('え', '1'),
        'ぉ' => ('お', '1'),
        'っ' => ('つ', '1'),
        'ゃ' => ('や', '1'),
        'ゅ' => ('ゆ', '1'),
        'ょ' => ('よ', '1'),
        'ゎ' => ('わ', '1'),
        'ゕ' => ('か', '1'),
        'ゖ' => ('け', '1'),
        'ゔ' => ('う', '2'),
        'が' => ('か', '2'),
        'ぎ' => ('き', '2'),
        'ぐ' => ('く', '2'),
        'げ' => ('け', '2'),
        'ご' => ('こ', '2'),
        'ざ' => ('さ', '2'),
        'じ' => ('し', '2'),
        'ず' => ('す', '2'),
        'ぜ' => ('せ', '2'),
        'ぞ' => ('そ', '2'),
        'だ' => ('た', '2'),
        'ぢ' => ('ち', '2'),
        'づ' => ('つ', '2'),
        'で' => ('て', '2'),
        'ど' => ('と', '2'),
        'ば' => ('は', '2'),
        'び' => ('ひ', '2'),
        'ぶ' => ('ふ', '2'),
        'べ' => ('へ', '2'),
        'ぼ' => ('ほ', '2'),
        'ぱ' => ('は', '3'),
        'ぴ' => ('ひ', '3'),
        'ぷ' => ('ふ', '3'),
        'ぺ' => ('へ', '3'),
        'ぽ' => ('ほ', '3'),
        other => (other, '0'),
    }
}

/// Convert a character to lowercase ASCII (handling fullwidth forms) or hiragana (from katakana).
fn to_hiragana_or_ascii(ch: char) -> char {
    let cp = ch as u32;
    if (0x30A1..=0x30F6).contains(&cp) {
        return char::from_u32(cp - 0x60).unwrap_or(ch);
    }
    if (0xFF01..=0xFF5E).contains(&cp) {
        let ascii = char::from_u32(cp - 0xFEE0).unwrap_or(ch);
        return ascii.to_ascii_lowercase();
    }
    ch.to_ascii_lowercase()
}

/// Build a deterministic Japanese Gojuon (五十音順 / JIS X 4061) collation key from `raw`.
///
/// Converts katakana to hiragana, normalizes fullwidth ASCII, expands prolonged sound marks (`ー`)
/// to the preceding vowel, strips dakuten/handakuten/small-kana into the primary key, and appends
/// a secondary diacritic tie-breaker so `清音 < 拗促音 < 濁音 < 半濁音` sorts deterministically.
pub fn normalize_ja_gojuon_key(raw: &str) -> String {
    let mut primary = String::with_capacity(raw.len());
    let mut secondary = String::with_capacity(raw.len());
    let mut prev_kana: Option<char> = None;

    for raw_ch in raw.trim().chars() {
        if raw_ch.is_whitespace() || matches!(raw_ch, '・' | '　' | '-' | '‐' | '―') {
            continue;
        }
        let ch = if raw_ch == 'ー' {
            prev_kana.and_then(hiragana_vowel).unwrap_or('あ')
        } else {
            to_hiragana_or_ascii(raw_ch)
        };
        if ('\u{3041}'..='\u{3096}').contains(&ch) {
            prev_kana = Some(ch);
            let (base, rank) = normalize_hiragana_base(ch);
            primary.push(base);
            secondary.push(rank);
        } else {
            prev_kana = None;
            primary.push(ch);
            secondary.push('0');
        }
    }

    primary.push('\0');
    primary.push_str(&secondary);
    primary
}

/// Classify a Japanese index entry into its Gojuon row heading `(sort_rank, heading)`.
///
/// Returns `(0, "あ") ..= (9, "わ")` for kana-headed entries and `(10, "英数・記号")` for
/// ASCII, symbols, or un-annotated kanji entries.
pub fn ja_gojuon_group_heading(raw: &str) -> (u8, &'static str) {
    let first = raw
        .trim()
        .chars()
        .find(|c| !c.is_whitespace() && !matches!(c, '「' | '『' | '（' | '(' | '[' | '"' | '\''))
        .map(to_hiragana_or_ascii);
    let Some(ch) = first else {
        return (10, "英数・記号");
    };
    let (base, _) = normalize_hiragana_base(ch);
    match base {
        'あ' | 'い' | 'う' | 'え' | 'お' => (0, "あ"),
        'か' | 'き' | 'く' | 'け' | 'こ' => (1, "か"),
        'さ' | 'し' | 'す' | 'せ' | 'そ' => (2, "さ"),
        'た' | 'ち' | 'つ' | 'て' | 'と' => (3, "た"),
        'な' | 'に' | 'ぬ' | 'ね' | 'の' => (4, "な"),
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => (5, "は"),
        'ま' | 'み' | 'む' | 'め' | 'も' => (6, "ま"),
        'や' | 'ゆ' | 'よ' => (7, "や"),
        'ら' | 'り' | 'る' | 'れ' | 'ろ' => (8, "ら"),
        'わ' | 'ゐ' | 'ゑ' | 'を' | 'ん' => (9, "わ"),
        _ => (10, "英数・記号"),
    }
}

/// Partition warichu (割注) text into `(first_half, second_half, full_chunk)` slices bounded by
/// `first_capacity` (grapheme clusters per sub-line on the first chunk) and `next_capacity`
/// (on subsequent chunks), respecting JLREQ strict kinsoku and inseparable pairs.
pub(crate) fn split_warichu_chunks(
    text: &str,
    first_capacity: usize,
    next_capacity: usize,
) -> Vec<(&str, &str, &str)> {
    let boundaries: Vec<usize> = icu_segmenter::GraphemeClusterSegmenter::new()
        .segment_str(text)
        .collect();
    let count = boundaries.len().saturating_sub(1);
    if count == 0 {
        return Vec::new();
    }

    let legal = |idx: usize| {
        let (a, b) = text.split_at(boundaries[idx]);
        let (Some(l), Some(r)) = (a.chars().next_back(), b.chars().next()) else {
            return true;
        };
        !is_kinsoku_no_end(l)
            && !is_kinsoku_no_start(r, LineBreak::Strict)
            && !is_inseparable_pair(l, r)
    };

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < count {
        let capacity = if out.is_empty() {
            first_capacity
        } else {
            next_capacity
        };
        let max_end = (start + 2 * capacity).min(count);
        let end = (start + 1..=max_end)
            .rev()
            .find(|&idx| legal(idx))
            .unwrap_or(max_end);
        let mid = start + (end - start).div_ceil(2);
        let split = if end - start <= 1 {
            end
        } else {
            ((start + 1).max(end.saturating_sub(capacity))..=(start + capacity).min(end - 1))
                .filter(|&idx| legal(idx))
                .min_by_key(|idx| idx.abs_diff(mid))
                .unwrap_or(mid)
        };
        let first = &text[boundaries[start]..boundaries[split]];
        let second = &text[boundaries[split]..boundaries[end]];
        let full = &text[boundaries[start]..boundaries[end]];
        out.push((first, second, full));
        start = end;
    }
    out
}
