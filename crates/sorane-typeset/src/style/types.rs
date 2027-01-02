// SPDX-License-Identifier: MIT OR Apache-2.0

//! Style enums, logical/physical edge containers, [`ComputedStyle`], and [`StyledTree`].

use std::{collections::BTreeMap, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    css::values::{ContentValue, CounterOp, LengthPercentage, StringSetEntry},
    dom::NodeId,
    font::{FontVariation, OpenTypeFeature, canonicalize_features},
};

/// Lowercase a short trimmed ASCII keyword into a fixed stack buffer without heap allocation.
fn trimmed_ascii_lower_buf<'a>(raw: &str, buf: &'a mut [u8; 32]) -> Option<&'a str> {
    let t = raw.trim();
    if t.len() > buf.len() || !t.is_ascii() {
        return None;
    }
    for (dst, &b) in buf.iter_mut().zip(t.as_bytes()) {
        *dst = b.to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..t.len()]).ok()
}

/// Commercial prepress overprint mode (`-sorane-overprint: auto | none | fill | stroke | all`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum OverprintMode {
    /// Automatic prepress overprint (e.g. K100% small black text in PDF/X-4, or ISO 19593-1 layers).
    #[default]
    Auto,
    /// Explicitly disable overprint (force knockout even for K100% small text).
    None,
    /// Overprint non-stroking (fill & text) operations (`/OP false /op true /OPM 1`).
    Fill,
    /// Overprint stroking operations (`/OP true /op false /OPM 1`).
    Stroke,
    /// Overprint both stroking and non-stroking operations (`/OP true /op true /OPM 1`).
    All,
}

impl OverprintMode {
    /// Return whether this mode is the default (`OverprintMode::Auto`).
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }

    /// Return the canonical CSS keyword for this mode.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Fill => "fill",
            Self::Stroke => "stroke",
            Self::All => "all",
        }
    }

    /// Parse a CSS `-sorane-overprint` value.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "auto" => Some(Self::Auto),
            "none" | "knockout" | "off" | "false" => Some(Self::None),
            "fill" => Some(Self::Fill),
            "stroke" => Some(Self::Stroke),
            "all" | "both" | "on" | "true" => Some(Self::All),
            _ => None,
        }
    }
}

/// ISO 19593-1 PDF Processing Steps layer classification (`-sorane-processing-step`).
///
/// Maps elements to a dedicated PDF Optional Content Group (`/Type /OCG`) carrying
/// `/GTS_Metadata << /GTS_ProcStepsGroup /<group> [/GTS_ProcStepsType /<step_type>] >>`
/// per ISO 19593-1:2018 / 2026 Clauses 6.1–6.2 and 7.2–7.3.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProcessingStep {
    /// ISO 19593-1 `GTS_ProcStepsGroup` PDF Name (e.g. `"Structural"`, `"White"`, `"Varnish"`,
    /// `"Braille"`, `"Dimensions"`, `"Legend"`, `"Positions"`, `"Primer"`).
    pub group: String,
    /// Optional ISO 19593-1 `GTS_ProcStepsType` PDF Name (e.g. `"Cutting"`, `"Creasing"`,
    /// `"Folding"`, `"Perforating"`, `"PartialCutting"`, `"Gluing"`, `"FoilStamping"`,
    /// `"Embossing"`, `"Debossing"`, `"Drilling"`, `"Bleed"`, `"VarnishFree"`, `"InkFree"`,
    /// `"Hologram"`, `"Barcode"`, `"ContentArea"`, `"CodingMarking"`, `"Imprinting"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_type: Option<String>,
}

fn is_safe_pdf_name_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl ProcessingStep {
    /// Construct a processing step with the given ISO 19593-1 group and optional type.
    pub fn new(group: impl Into<String>, step_type: Option<String>) -> Self {
        Self {
            group: group.into(),
            step_type,
        }
    }

    /// Parse a CSS `-sorane-processing-step` value.
    ///
    /// Accepts standard kebab-case shortcuts (e.g. `structural-cutting`, `structural-creasing`,
    /// `varnish`, `white`, `braille`, `dimensions`, `legend`, `positions-barcode`) as well as
    /// explicit ISO 19593-1 `Group/Type` syntax (e.g. `Structural/Cutting`, `Positions/Hologram`).
    pub fn parse_css(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == "none" || lower == "normal" {
            return None;
        }
        let standard = match lower.as_str() {
            "structural-cutting" | "cutting" | "dieline" => Some(("Structural", Some("Cutting"))),
            "structural-creasing" | "creasing" => Some(("Structural", Some("Creasing"))),
            "structural-folding" | "folding" => Some(("Structural", Some("Folding"))),
            "structural-perforating" | "structural-perforation" | "perforating" => {
                Some(("Structural", Some("Perforating")))
            }
            "structural-partial-cutting" | "partial-cutting" | "kiss-cut" => {
                Some(("Structural", Some("PartialCutting")))
            }
            "structural-reverse-creasing" => Some(("Structural", Some("ReverseCreasing"))),
            "structural-reverse-partial-cutting" => {
                Some(("Structural", Some("ReversePartialCutting")))
            }
            "structural-gluing" | "structural-glue-area" | "gluing" => {
                Some(("Structural", Some("Gluing")))
            }
            "structural-foil-stamping" | "foil-stamping" | "foil" => {
                Some(("Structural", Some("FoilStamping")))
            }
            "structural-embossing" | "embossing" => Some(("Structural", Some("Embossing"))),
            "structural-debossing" | "debossing" => Some(("Structural", Some("Debossing"))),
            "structural-drilling" | "drilling" => Some(("Structural", Some("Drilling"))),
            "structural-bleed" => Some(("Structural", Some("Bleed"))),
            "structural-varnish-free" | "varnish-free" => Some(("Structural", Some("VarnishFree"))),
            "structural-ink-free" | "ink-free" => Some(("Structural", Some("InkFree"))),
            "braille" => Some(("Braille", None)),
            "dimensions" => Some(("Dimensions", None)),
            "legend" => Some(("Legend", None)),
            "white" => Some(("White", None)),
            "varnish" => Some(("Varnish", None)),
            "primer" => Some(("Primer", None)),
            "positions-hologram" | "hologram" => Some(("Positions", Some("Hologram"))),
            "positions-barcode" | "barcode" => Some(("Positions", Some("Barcode"))),
            "positions-content-area" | "content-area" => Some(("Positions", Some("ContentArea"))),
            "positions-coding-marking" | "coding-marking" => {
                Some(("Positions", Some("CodingMarking")))
            }
            "positions-imprinting" | "imprinting" => Some(("Positions", Some("Imprinting"))),
            _ => None,
        };
        if let Some((group, step_type)) = standard {
            return Some(Self {
                group: group.to_owned(),
                step_type: step_type.map(str::to_owned),
            });
        }
        // Explicit `Group/Type` or `Group` syntax (case-preserving for standard/private PDF Names).
        if let Some((g, t)) = trimmed.split_once('/') {
            let g = g.trim();
            let t = t.trim();
            if is_safe_pdf_name_token(g) && is_safe_pdf_name_token(t) {
                return Some(Self {
                    group: g.to_owned(),
                    step_type: Some(t.to_owned()),
                });
            }
            return None;
        }
        if is_safe_pdf_name_token(trimmed) {
            return Some(Self {
                group: trimmed.to_owned(),
                step_type: None,
            });
        }
        None
    }

    /// Return the human-readable PDF OCG `/Name` label (e.g. `"Structural - Cutting"` or `"Varnish"`).
    pub fn layer_name(&self) -> String {
        match &self.step_type {
            Some(ty) => format!("{} - {ty}", self.group),
            None => self.group.clone(),
        }
    }

    /// Return the canonical CSS roundtrip string (`"Group/Type"` or `"Group"`).
    pub fn to_css_value(&self) -> String {
        match &self.step_type {
            Some(ty) => format!("{}/{ty}", self.group),
            None => self.group.clone(),
        }
    }

    /// Return whether this processing step represents a printed separation layer (`White`,
    /// `Varnish`, `Primer`, `Braille`) rather than non-printing finishing/technical geometry.
    pub fn is_printing(&self) -> bool {
        matches!(
            self.group.as_str(),
            "White" | "Varnish" | "Primer" | "Braille"
        )
    }

    /// Return whether objects in this processing step may overlap the printed surface and
    /// therefore require overprinting spot colors per ISO 19593-1 Clauses 6.3 and 7.4.
    pub fn requires_overprint_spot(&self) -> bool {
        !matches!(self.group.as_str(), "Legend" | "Dimensions")
    }
}

/// Inline base direction (`direction: ltr | rtl`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Direction {
    /// Left-to-right inline progression (`ltr`).
    #[default]
    Ltr,
    /// Right-to-left inline progression (`rtl`).
    Rtl,
}

/// CSS `unicode-bidi` algorithm control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum UnicodeBidi {
    /// Default bidirectional behavior (`normal`).
    #[default]
    Normal,
    /// Open an additional embedding level (`embed`).
    Embed,
    /// Directionally isolate content (`isolate`).
    Isolate,
    /// Force character directionality to match `direction` (`bidi-override`).
    BidiOverride,
    /// Combine `isolate` and `bidi-override` (`isolate-override`).
    IsolateOverride,
    /// Determine paragraph base direction from first strong character (`plaintext`).
    Plaintext,
}

/// CSS Fonts 4 `font-optical-sizing` control (`auto` | `none`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FontOpticalSizing {
    /// Automatically map font size (`pt`) onto the OpenType `opsz` axis when present (`auto`).
    #[default]
    Auto,
    /// Disable automatic `opsz` axis adjustment (`none`).
    None,
}

/// Writing mode controlling logical-to-physical axis projection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum WritingMode {
    /// Horizontal top-to-bottom (`horizontal-tb`).
    #[default]
    HorizontalTb,
    /// Vertical right-to-left (`vertical-rl`).
    VerticalRl,
    /// Vertical left-to-right (`vertical-lr`).
    VerticalLr,
}

impl WritingMode {
    /// Return whether lines advance vertically along the inline axis.
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::VerticalRl | Self::VerticalLr)
    }
}

/// Glyph orientation inside vertical writing modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextOrientation {
    /// UAX #50 default (`mixed`).
    #[default]
    Mixed,
    /// All glyphs upright (`upright`).
    Upright,
    /// All glyphs rotated sideways (`sideways`).
    Sideways,
}

/// Tate-chu-yoko (`text-combine-upright`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextCombineUpright {
    /// Normal layout (`none`).
    #[default]
    None,
    /// Combine entire inline box upright (`all`).
    All,
    /// Combine maximal ASCII digit sequences up to the specified length.
    Digits(u8),
}

/// Line breaking strictness for Japanese kinsoku shori.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum LineBreak {
    /// UA default (`auto`).
    #[default]
    Auto,
    /// Permissive breaking (`loose`).
    Loose,
    /// Standard breaking (`normal`).
    Normal,
    /// Strict JLREQ breaking (`strict`).
    Strict,
    /// Break at any typographic boundary (`anywhere`).
    Anywhere,
}

/// Replaced element sizing policy (`object-fit`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ObjectFit {
    /// Stretch to fill the specified box (`fill`).
    #[default]
    Fill,
    /// Scale to fit inside preserving aspect ratio (`contain`).
    Contain,
    /// Scale to cover the box preserving aspect ratio (`cover`).
    Cover,
    /// Do not resize (`none`).
    None,
    /// Like `contain`, never scaling above intrinsic size (`scale-down`).
    ScaleDown,
}

/// CSS Text 4 `text-spacing-trim` policy for fullwidth CJK punctuation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextSpacingTrim {
    /// Default JLREQ consecutive punctuation compression and line-start opening bracket trim (`normal`).
    #[default]
    Normal,
    /// Preserve fullwidth punctuation without trimming (`space-all`).
    SpaceAll,
    /// Preserve fullwidth at line start, while compressing consecutive punctuation (`space-first`).
    SpaceFirst,
    /// Always trim line-start opening brackets and consecutive punctuation (`trim-start`).
    TrimStart,
    /// Trim all fullwidth CJK punctuation using half-width OpenType metrics `halt`/`vhal` (`trim-all`).
    TrimAll,
}

/// CSS Text 4 `text-autospace` policy for automatic CJK-Latin / CJK-numeric spacing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextAutospace {
    /// Automatically insert quarter-em spacing between CJK ideographs and ASCII letters/digits (`normal`).
    #[default]
    Normal,
    /// Disable automatic CJK-Latin and CJK-numeric spacing (`no-autospace`).
    NoAutospace,
    /// Space only between CJK ideographs and ASCII alphabetic letters (`ideograph-alpha`).
    IdeographAlpha,
    /// Space only between CJK ideographs and ASCII digits (`ideograph-numeric`).
    IdeographNumeric,
}

impl TextAutospace {
    /// Return whether automatic spacing applies between a CJK ideograph and an ASCII character `other`.
    pub fn spaces_ideograph_and(self, other: char) -> bool {
        match self {
            Self::Normal => other.is_ascii_alphanumeric(),
            Self::NoAutospace => false,
            Self::IdeographAlpha => other.is_ascii_alphabetic(),
            Self::IdeographNumeric => other.is_ascii_digit(),
        }
    }
}

/// CSS Text 4 `text-wrap` / `text-wrap-style` paragraph line-breaking policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextWrap {
    /// Default greedy line wrapping (`wrap` / `auto`, preserves exact legislation compatibility).
    #[default]
    Wrap,
    /// Paragraph-wide Knuth-Plass optimal line breaking (`pretty`).
    Pretty,
    /// Balanced line lengths minimizing raggedness while preserving minimum line count (`balance`).
    Balance,
    /// Disable soft line wrapping (`nowrap`).
    NoWrap,
}

/// CSS Text 3 `hyphens` policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Hyphens {
    /// Suppress automatic and soft-hyphenation breaks (`none`).
    None,
    /// Break only at explicit hyphens and soft hyphens `&shy;` (`manual`, default).
    #[default]
    Manual,
    /// Automatic language-aware Liang hyphenation plus `&shy;` (`auto`).
    Auto,
}

/// Hanging punctuation policy (`hanging-punctuation`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum HangingPunctuation {
    /// Disabled (`none`).
    #[default]
    None,
    /// Allow end punctuation to hang (`allow-end`).
    AllowEnd,
    /// Hang opening punctuation (`first`).
    First,
    /// Hang closing punctuation (`last`).
    Last,
    /// Force end punctuation to hang (`force-end`).
    ForceEnd,
    /// Hang opening punctuation at line start AND allow end punctuation to hang (`first allow-end`).
    FirstAllowEnd,
    /// Hang opening punctuation at line start AND force end punctuation to hang (`first force-end`).
    FirstForceEnd,
    /// Hang opening punctuation at line start AND closing punctuation at block end (`first last`).
    FirstLast,
}

impl HangingPunctuation {
    /// Returns `true` if opening punctuation may hang at inline start (`first`).
    pub const fn hangs_first(self) -> bool {
        matches!(
            self,
            Self::First | Self::FirstAllowEnd | Self::FirstForceEnd | Self::FirstLast
        )
    }

    /// Returns `true` if end punctuation may hang (`allow-end` / `force-end`).
    pub const fn hangs_end(self) -> bool {
        matches!(
            self,
            Self::AllowEnd | Self::ForceEnd | Self::FirstAllowEnd | Self::FirstForceEnd
        )
    }

    /// Returns `true` if end punctuation is forced to hang (`force-end`).
    pub const fn forces_end(self) -> bool {
        matches!(self, Self::ForceEnd | Self::FirstForceEnd)
    }

    /// Returns `true` if closing punctuation may hang at last line end (`last`).
    pub const fn hangs_last(self) -> bool {
        matches!(self, Self::Last | Self::FirstLast)
    }
}

/// Container block margin trimming policy (`margin-trim`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum MarginTrim {
    /// Do not trim child margins (`none`).
    #[default]
    None,
    /// Trim both `block-start` on first child and `block-end` on last child (`block`).
    Block,
    /// Trim `block-start` margin on first child (`block-start`).
    BlockStart,
    /// Trim `block-end` margin on last child (`block-end`).
    BlockEnd,
}

/// Ruby annotation placement relative to base text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum RubyPosition {
    /// Over (top in horizontal, right in `vertical-rl`).
    #[default]
    Over,
    /// Under (bottom in horizontal, left in `vertical-rl`).
    Under,
}

/// Ruby annotation justification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum RubyAlign {
    /// Distribute extra space around ruby characters (`space-around`).
    #[default]
    SpaceAround,
    /// Start-aligned (`start`).
    Start,
    /// Centered (`center`).
    Center,
    /// Space between characters (`space-between`).
    SpaceBetween,
}

/// CSS `display` box type subset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Display {
    /// `block`
    Block,
    /// `inline`
    #[default]
    Inline,
    /// `inline-block`
    InlineBlock,
    /// `list-item`
    ListItem,
    /// `table`
    Table,
    /// `table-header-group`
    TableHeaderGroup,
    /// `table-row-group`
    TableRowGroup,
    /// `table-footer-group`
    TableFooterGroup,
    /// `table-row`
    TableRow,
    /// `table-cell`
    TableCell,
    /// `table-caption`
    TableCaption,
    /// `flex`
    Flex,
    /// `grid`
    Grid,
    /// `ruby`
    Ruby,
    /// `ruby-base`
    RubyBase,
    /// `ruby-text`
    RubyText,
    /// `none`
    None,
}

impl Display {
    /// Return whether this display value establishes a block-level box.
    pub fn is_block_level(self) -> bool {
        matches!(
            self,
            Self::Block
                | Self::ListItem
                | Self::Table
                | Self::TableHeaderGroup
                | Self::TableRowGroup
                | Self::TableFooterGroup
                | Self::TableRow
                | Self::TableCaption
                | Self::Flex
                | Self::Grid
        )
    }
}

/// Placement side for table `<caption>` elements (`caption-side`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum CaptionSide {
    /// Place caption above the table (`top` / `block-start`).
    #[default]
    Top,
    /// Place caption below the table (`bottom` / `block-end`).
    Bottom,
}

/// Table column sizing algorithm (`table-layout`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TableLayout {
    /// Content-driven automatic column sizing (`auto`).
    #[default]
    Auto,
    /// Fixed column sizing honoring `<col>`/`<th>`/`<td>` hints and equal shares (`fixed`).
    Fixed,
}

/// Table border model (`border-collapse`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum BorderCollapse {
    /// Separate cell borders spaced by `border-spacing` (`separate`).
    #[default]
    Separate,
    /// Collapsed adjacent cell borders with zero gap (`collapse`).
    Collapse,
}

/// Text case/width transformation (`text-transform`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextTransform {
    /// Leave text unchanged (`none`).
    #[default]
    None,
    /// Uppercase mapping (`uppercase`).
    Uppercase,
    /// Lowercase mapping (`lowercase`).
    Lowercase,
    /// Capitalize word-initial letters (`capitalize`).
    Capitalize,
    /// Map ASCII printable characters and spaces to fullwidth forms (`full-width`).
    FullWidth,
}

/// Box painting visibility (`visibility`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Visibility {
    /// Painted normally (`visible`).
    #[default]
    Visible,
    /// Invisible while reserving layout space (`hidden`).
    Hidden,
    /// Collapsed table row/column or hidden (`collapse`).
    Collapse,
}

/// Fragmentation break control for `break-before` and `break-after`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum BreakValue {
    /// No forced break (`auto`).
    #[default]
    Auto,
    /// Force break to next page (`page` / `always`).
    Page,
    /// Force break to physical right page (`right`).
    Right,
    /// Force break to physical left page (`left`).
    Left,
    /// Force break to recto (opening/odd) page (`recto` — right in LTR, left in RTL vertical-rl).
    Recto,
    /// Force break to verso (back/even) page (`verso` — left in LTR, right in RTL vertical-rl).
    Verso,
    /// Force break to next column (`column`).
    Column,
    /// Avoid breaking at this boundary (`avoid`).
    Avoid,
}

impl BreakValue {
    /// Return `true` if this break value forces a page boundary (including side/parity breaks).
    pub const fn forces_page_break(self) -> bool {
        matches!(
            self,
            Self::Page | Self::Right | Self::Left | Self::Recto | Self::Verso
        )
    }
}

/// Fragmentation break control for `break-inside`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum BreakInside {
    /// Allow breaks inside (`auto`).
    #[default]
    Auto,
    /// Avoid breaking inside (`avoid`).
    Avoid,
}

/// Control how box backgrounds, borders, and rounded corners behave across fragmentation breaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum BoxDecorationBreak {
    /// Slice decorations across fragment edges (`slice`).
    #[default]
    Slice,
    /// Repeat full corner radii and padding on every fragment (`clone`).
    Clone,
}

/// CSS `float` value including GCPM footnotes and page floats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FloatValue {
    /// Normal flow (`none`).
    #[default]
    None,
    /// Physical left float (`left`).
    Left,
    /// Physical right float (`right`).
    Right,
    /// Page float top (`top`).
    Top,
    /// Page float bottom (`bottom`).
    Bottom,
    /// GCPM footnote float (`footnote`).
    Footnote,
    /// Margin sidenote float (`sidenote` / `margin-note`).
    Sidenote,
    /// Logical block-start float (`block-start`).
    BlockStart,
    /// Logical block-end float (`block-end`).
    BlockEnd,
    /// Logical inline-start float (`inline-start`).
    InlineStart,
    /// Logical inline-end float (`inline-end`).
    InlineEnd,
    /// Page float snapping to nearest block edge (`snap-block`).
    SnapBlock,
}

/// CSS `border-style` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum BorderStyle {
    /// Continuous solid stroke (`solid`, default).
    #[default]
    Solid,
    /// Dashed stroke (`dashed`).
    Dashed,
    /// Dotted stroke (`dotted`).
    Dotted,
    /// Twin parallel stroke (`double`).
    Double,
    /// Suppress border stroke (`none` / `hidden`).
    None,
}

/// CSS `clear` value for clearing left/right inline floats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ClearValue {
    /// Do not clear floats (`none`).
    #[default]
    None,
    /// Clear left floats (`left` / `inline-start`).
    Left,
    /// Clear right floats (`right` / `inline-end`).
    Right,
    /// Clear both left and right floats (`both`).
    Both,
}

/// CSS Multi-column `column-fill` mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ColumnFill {
    /// Fill columns sequentially (`auto`).
    #[default]
    Auto,
    /// Balance content heights evenly across columns (`balance`).
    Balance,
}

/// CSS `position` property value including GCPM `running(<ident>)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub enum PositionValue {
    /// Normal flow (`static`).
    #[default]
    Static,
    /// Relative offset (`relative`).
    Relative,
    /// Out-of-flow absolute (`absolute`).
    Absolute,
    /// Out-of-flow fixed (`fixed`).
    Fixed,
    /// Sticky positioning (`sticky`).
    Sticky,
    /// GCPM running element removed from normal flow (`running(<ident>)`).
    Running(String),
}

/// Inline text alignment (`text-align`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextAlign {
    /// Logical start (`start`).
    #[default]
    Start,
    /// Logical end (`end`).
    End,
    /// Physical left (`left`).
    Left,
    /// Physical right (`right`).
    Right,
    /// Centered (`center`).
    Center,
    /// Justified (`justify`).
    Justify,
}

/// Last-line inline alignment (`text-align-last`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextAlignLast {
    /// Inherit behavior from `text-align` (`auto`).
    #[default]
    Auto,
    /// Logical start (`start`).
    Start,
    /// Logical end (`end`).
    End,
    /// Physical left (`left`).
    Left,
    /// Physical right (`right`).
    Right,
    /// Centered (`center`).
    Center,
    /// Justified (`justify`).
    Justify,
}

/// Multi-column span behavior (`column-span`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ColumnSpan {
    /// Stay within the current column (`none`).
    #[default]
    None,
    /// Span all columns (`all`).
    All,
}

/// GCPM footnote display mode (`footnote-display`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FootnoteDisplay {
    /// Block-level footnote (`block`).
    #[default]
    Block,
    /// Inline footnote (`inline`).
    Inline,
    /// Compact footnote (`compact`).
    Compact,
}

/// GCPM footnote placement policy (`footnote-policy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FootnotePolicy {
    /// Allow footnote deferral to the next page if space is tight (`auto`).
    #[default]
    Auto,
    /// Keep the referring line and its footnote on the same page (`line`).
    Line,
    /// Keep the entire referring block and its footnote on the same page (`block`).
    Block,
}

/// Flexbox main-axis direction (`flex-direction`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FlexDirectionStyle {
    /// Horizontal left-to-right (`row`).
    #[default]
    Row,
    /// Horizontal right-to-left (`row-reverse`).
    RowReverse,
    /// Vertical top-to-bottom (`column`).
    Column,
    /// Vertical bottom-to-top (`column-reverse`).
    ColumnReverse,
}

/// Flexbox wrapping policy (`flex-wrap`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum FlexWrapStyle {
    /// Single line (`nowrap`).
    #[default]
    NoWrap,
    /// Multi-line wrap (`wrap`).
    Wrap,
    /// Multi-line reverse wrap (`wrap-reverse`).
    WrapReverse,
}

/// Cross-axis item alignment for flex/grid containers (`align-items`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum AlignItemsStyle {
    /// Stretch items to fill cross axis (`stretch`).
    #[default]
    Stretch,
    /// Align items at start (`start` / `flex-start`).
    Start,
    /// Align items at end (`end` / `flex-end`).
    End,
    /// Center items (`center`).
    Center,
}

/// Main-axis content distribution for flex/grid containers (`justify-content`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum JustifyContentStyle {
    /// Pack items toward start (`start` / `flex-start`).
    #[default]
    Start,
    /// Pack items toward end (`end` / `flex-end`).
    End,
    /// Center items (`center`).
    Center,
    /// Distribute with space between items (`space-between`).
    SpaceBetween,
    /// Distribute with equal space around items (`space-around`).
    SpaceAround,
    /// Distribute with equal space between and around items (`space-evenly`).
    SpaceEvenly,
}

/// Logical four-edge box property container.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LogicalEdges<T> {
    /// Leading edge along the block axis.
    pub block_start: T,
    /// Trailing edge along the block axis.
    pub block_end: T,
    /// Leading edge along the inline axis.
    pub inline_start: T,
    /// Trailing edge along the inline axis.
    pub inline_end: T,
}

impl<T: Copy> LogicalEdges<T> {
    /// Create edges with all four sides set to `value`.
    pub const fn uniform(value: T) -> Self {
        Self {
            block_start: value,
            block_end: value,
            inline_start: value,
            inline_end: value,
        }
    }
}

/// Physical four-edge box property container (`top`, `right`, `bottom`, `left`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PhysicalEdges<T> {
    /// Top edge.
    pub top: T,
    /// Right edge.
    pub right: T,
    /// Bottom edge.
    pub bottom: T,
    /// Left edge.
    pub left: T,
}

/// Logical-normalized computed style for a DOM element or pseudo-element.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComputedStyle {
    /// Resolved writing mode.
    pub writing_mode: WritingMode,
    /// Inline base direction (`direction: ltr | rtl`).
    pub direction: Direction,
    /// Bidirectional embedding/isolation control (`unicode-bidi`).
    pub unicode_bidi: UnicodeBidi,
    /// Inherited BCP 47 language tag from HTML `lang="..."` attribute.
    pub lang: Option<String>,
    /// Vertical glyph orientation.
    pub text_orientation: TextOrientation,
    /// Tate-chu-yoko combination.
    pub text_combine_upright: TextCombineUpright,
    /// Emphasis marks (`text-emphasis` / `-webkit-text-emphasis`).
    pub text_emphasis: Option<String>,
    /// Line-break strictness (JLREQ).
    pub line_break: LineBreak,
    /// Preserve full-width punctuation in vertical paragraphs (`text-spacing-trim: space-all`).
    pub space_all: bool,
    /// CSS Text 4 `text-spacing-trim` policy (`normal`, `space-all`, `space-first`, `trim-start`).
    pub text_spacing_trim: TextSpacingTrim,
    /// CSS Text 4 `text-autospace` policy (`normal`, `no-autospace`, `ideograph-alpha`, `ideograph-numeric`).
    pub text_autospace: TextAutospace,
    /// CSS Text 4 `text-wrap` / `text-wrap-style` policy (`wrap`, `pretty`, `balance`, `nowrap`).
    pub text_wrap: TextWrap,
    /// CSS Text 3 `hyphens` policy (`none`, `manual`, `auto`).
    pub hyphens: Hyphens,
    /// Hanging punctuation rule.
    pub hanging_punctuation: HangingPunctuation,
    /// Ruby placement.
    pub ruby_position: RubyPosition,
    /// Ruby alignment.
    pub ruby_align: RubyAlign,

    /// Computed font size in points (`pt`).
    pub font_size_pt: f32,
    /// Numeric font weight (`100..=900`).
    pub font_weight: u16,
    /// Font style keyword (`normal`, `italic`, `oblique`).
    pub font_style: String,
    /// Font family stack string.
    pub font_family: Option<String>,
    /// OpenType features derived from `font-variant-*` descriptors.
    pub font_variant_features: Vec<OpenTypeFeature>,
    /// Explicit OpenType features from `font-feature-settings` (takes precedence over `font-variant-*`).
    pub font_feature_settings: Vec<OpenTypeFeature>,
    /// Explicit Variable Font axis settings (`font-variation-settings`).
    pub font_variation_settings: Vec<FontVariation>,
    /// Optical sizing policy (`font-optical-sizing: auto | none`).
    pub font_optical_sizing: FontOpticalSizing,
    /// Line height multiplier or raw length string.
    pub line_height: Option<String>,
    /// Inline text alignment.
    pub text_align: TextAlign,
    /// Last-line text alignment.
    pub text_align_last: TextAlignLast,
    /// First-line indentation along the inline axis.
    pub text_indent: Option<LengthPercentage>,
    /// Whitespace handling (`normal`, `pre`, `pre-wrap`, `nowrap`, etc.).
    pub white_space: String,
    /// Foreground color literal.
    pub color: Option<String>,

    /// Computed `display` box type.
    pub display: Display,
    /// Logical inline size (`width` in horizontal, `height` in vertical).
    pub inline_size: LengthPercentage,
    /// Logical block size (`height` in horizontal, `width` in vertical).
    pub block_size: LengthPercentage,
    /// Minimum logical inline size.
    pub min_inline_size: Option<LengthPercentage>,
    /// Maximum logical inline size.
    pub max_inline_size: Option<LengthPercentage>,
    /// Minimum logical block size.
    pub min_block_size: Option<LengthPercentage>,
    /// Maximum logical block size.
    pub max_block_size: Option<LengthPercentage>,
    /// Logical margins.
    pub margin: LogicalEdges<LengthPercentage>,
    /// Logical padding.
    pub padding: LogicalEdges<LengthPercentage>,
    /// Logical border widths in points (`pt`).
    pub border_width: LogicalEdges<f32>,

    /// Named page assignment (`page: landscape`).
    pub page: Option<String>,
    /// Forced/avoided break before box.
    pub break_before: BreakValue,
    /// Forced/avoided break after box.
    pub break_after: BreakValue,
    /// Break policy inside box.
    pub break_inside: BreakInside,
    /// Fragment decoration behavior (`box-decoration-break: slice | clone`).
    pub box_decoration_break: BoxDecorationBreak,
    /// Minimum lines at block start (`orphans`).
    pub orphans: u16,
    /// Minimum lines at block end (`widows`).
    pub widows: u16,
    /// Positioning mode (`position`), including GCPM `running(<ident>)`.
    pub position: PositionValue,
    /// Float / footnote placement.
    pub float: FloatValue,
    /// Float clearing (`clear: none | left | right | both`).
    pub clear: ClearValue,
    /// Positioning offsets (`top`, `right`, `bottom`, `left` / `inset`).
    pub inset_top: Option<LengthPercentage>,
    /// Physical `right` offset for positioned elements.
    pub inset_right: Option<LengthPercentage>,
    /// Physical `bottom` offset for positioned elements.
    pub inset_bottom: Option<LengthPercentage>,
    /// Physical `left` offset for positioned elements.
    pub inset_left: Option<LengthPercentage>,
    /// GCPM `string-set` captures.
    pub string_set: Vec<StringSetEntry>,
    /// CSS `counter-reset` operations.
    pub counter_reset: Vec<CounterOp>,
    /// CSS `counter-set` operations.
    pub counter_set: Vec<CounterOp>,
    /// CSS `counter-increment` operations.
    pub counter_increment: Vec<CounterOp>,
    /// Suppress default list marker (`list-style: none` / `list-style-type: none`).
    pub list_style_none: bool,
    /// Optional explicit `list-style-type` / `@counter-style` name.
    pub list_style_type: Option<String>,
    /// CSS generated `content` value.
    pub content: ContentValue,
    /// Multi-column count (`column-count`).
    pub column_count: Option<u8>,
    /// Multi-column gap in points (`pt`).
    pub column_gap_pt: Option<f32>,
    /// Multi-column separator rule string (`column-rule`).
    pub column_rule: Option<String>,
    /// Multi-column span behavior (`column-span`).
    pub column_span: ColumnSpan,
    /// Multi-column fill strategy (`column-fill: auto | balance`).
    pub column_fill: ColumnFill,
    /// GCPM footnote display mode (`footnote-display`).
    pub footnote_display: FootnoteDisplay,
    /// GCPM footnote placement policy (`footnote-policy`).
    pub footnote_policy: FootnotePolicy,
    /// Optional named footnote stream (`float: footnote(<name>)` or `--sorane-footnote-stream`).
    pub footnote_stream: Option<String>,
    /// Flexbox main-axis direction (`flex-direction`).
    pub flex_direction: FlexDirectionStyle,
    /// Flexbox wrapping policy (`flex-wrap`).
    pub flex_wrap: FlexWrapStyle,
    /// Flexbox grow factor (`flex-grow`).
    pub flex_grow: f32,
    /// Flexbox shrink factor (`flex-shrink`).
    pub flex_shrink: f32,
    /// Row gap between grid/flex tracks in points (`pt`).
    pub row_gap_pt: Option<f32>,
    /// Raw CSS `grid-template-columns` value.
    pub grid_template_columns: Option<String>,
    /// Cross-axis item alignment (`align-items`).
    pub align_items: AlignItemsStyle,
    /// Main-axis content distribution (`justify-content`).
    pub justify_content: JustifyContentStyle,
    /// Background color literal (`background-color` / `background`).
    pub background_color: Option<String>,
    /// Optional CSS `background-image` (`linear-gradient(...)` or `url(...)`).
    pub background_image: Option<String>,
    /// Border color literal (`border-color` / `border`).
    pub border_color: Option<String>,
    /// Border stroke style (`solid`, `dashed`, `dotted`, `double`, `none`).
    pub border_style: BorderStyle,
    /// Logical inline-start accent border color (`border-inline-start` / `border-left`).
    pub border_inline_start_color: Option<String>,
    /// Uniform corner radius in points (`border-radius`).
    pub border_radius_pt: f32,
    /// Per-corner radii `[top_left, top_right, bottom_right, bottom_left]` in points (`pt`).
    pub border_radii_pt: [f32; 4],
    /// Additional horizontal/vertical glyph tracking in points (`letter-spacing`).
    pub letter_spacing_pt: f32,
    /// Text underline decoration (`text-decoration: underline`).
    pub text_decoration_underline: bool,
    /// Text strikethrough decoration (`text-decoration: line-through`).
    pub text_decoration_line_through: bool,
    /// Optional underline vertical offset in points (`text-underline-offset`).
    pub text_underline_offset_pt: Option<f32>,
    /// Optional underline/line-through stroke thickness in points (`text-decoration-thickness`).
    pub text_decoration_thickness_pt: Option<f32>,
    /// Container child block margin trimming (`margin-trim`).
    pub margin_trim: MarginTrim,
    /// Replaced element sizing policy (`object-fit`).
    pub object_fit: ObjectFit,

    /// Inherited and declared CSS custom properties (`--*`).
    pub custom_properties: BTreeMap<String, String>,

    /// Typed inherited extended properties (copy-on-write via `Arc` on inheritance).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_arc"
    )]
    pub(crate) inherited_ext: Option<Arc<InheritedExtStyle>>,

    /// Typed non-inherited extended properties (lazily allocated; never inherited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) local_ext: Option<Box<LocalExtStyle>>,
}

fn serialize_opt_arc<T, S>(val: &Option<Arc<T>>, serializer: S) -> Result<S::Ok, S::Error>
where
    T: Serialize,
    S: serde::Serializer,
{
    match val {
        Some(arc) => serializer.serialize_some(arc.as_ref()),
        None => serializer.serialize_none(),
    }
}

/// Resolved CSS `quotes` declaration (`auto` | `none` | explicit pairs).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) enum QuotesValue {
    #[default]
    Auto,
    None,
    Pairs(Vec<(String, String)>),
}

/// Typed inherited extended style properties (replaces internal `--sorane-*` smuggling in
/// `custom_properties`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct InheritedExtStyle {
    pub(crate) root_font_size_pt: f32,
    pub(crate) caption_side: CaptionSide,
    pub(crate) overflow_wrap: OverflowWrap,
    pub(crate) border_collapse: BorderCollapse,
    pub(crate) border_spacing_pt: (f32, f32),
    pub(crate) text_transform: TextTransform,
    pub(crate) visibility: Visibility,
    pub(crate) overprint: OverprintMode,
    pub(crate) processing_step: Option<ProcessingStep>,
    pub(crate) line_snap: Option<LineSnap>,
    pub(crate) word_spacing_pt: f32,
    pub(crate) list_style_position: ListStylePosition,
    pub(crate) text_shadow: Option<String>,
    pub(crate) paragraph_start_bracket: ParagraphStartBracket,
    pub(crate) text_underline_position: TextUnderlinePosition,
    pub(crate) text_emphasis_position: TextEmphasisPosition,
    pub(crate) text_emphasis_color: Option<String>,
    pub(crate) ruby_overhang: RubyOverhang,
    pub(crate) ruby_merge: RubyMerge,
    pub(crate) warichu_brackets: bool,
    pub(crate) widow_chars: u8,
    pub(crate) mojigumi_preset: MojigumiPreset,
    pub(crate) quotes: QuotesValue,
    pub(crate) print_color_adjust: PrintColorAdjust,
}

impl Default for InheritedExtStyle {
    fn default() -> Self {
        Self {
            root_font_size_pt: 12.0,
            caption_side: CaptionSide::Top,
            overflow_wrap: OverflowWrap::Normal,
            border_collapse: BorderCollapse::Separate,
            border_spacing_pt: (0.0, 0.0),
            text_transform: TextTransform::None,
            visibility: Visibility::Visible,
            overprint: OverprintMode::Auto,
            processing_step: None,
            line_snap: None,
            word_spacing_pt: 0.0,
            list_style_position: ListStylePosition::Outside,
            text_shadow: None,
            paragraph_start_bracket: ParagraphStartBracket::Auto,
            text_underline_position: TextUnderlinePosition::Auto,
            text_emphasis_position: TextEmphasisPosition::OverRight,
            text_emphasis_color: None,
            ruby_overhang: RubyOverhang::Auto,
            ruby_merge: RubyMerge::Separate,
            warichu_brackets: false,
            widow_chars: 0,
            mojigumi_preset: MojigumiPreset::Standard,
            quotes: QuotesValue::Auto,
            print_color_adjust: PrintColorAdjust::Economy,
        }
    }
}

/// Typed non-inherited extended style properties (replaces internal `--sorane-local-*` and
/// non-inherited `--sorane-*` smuggling in `custom_properties`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct LocalExtStyle {
    pub(crate) vertical_align: VerticalAlign,
    pub(crate) table_layout: TableLayout,
    pub(crate) aspect_ratio: Option<f32>,
    pub(crate) box_sizing: BoxSizing,
    pub(crate) content_raw: Option<String>,
    pub(crate) gyodori: Option<u8>,
    pub(crate) jidori: Option<u16>,
    pub(crate) gyodori_trim: Option<bool>,
    pub(crate) spread_span: bool,
    pub(crate) explicit_border: bool,
    pub(crate) explicit_font_size: bool,
    /// Per-side border color overrides `[top, right, bottom, left]`.
    pub(crate) side_border_colors: [Option<String>; 4],
    /// Per-side border style overrides `[top, right, bottom, left]`.
    pub(crate) side_border_styles: [Option<BorderStyle>; 4],
    pub(crate) background_size: Option<String>,
    pub(crate) background_position: Option<String>,
    pub(crate) background_repeat: Option<String>,
    pub(crate) object_position: Option<String>,
    pub(crate) opacity: f32,
    pub(crate) z_index: Option<i32>,
    pub(crate) line_grid: LineGrid,
    pub(crate) overflow: Overflow,
    pub(crate) box_shadow: Option<String>,
    pub(crate) transform: Option<String>,
    pub(crate) transform_origin: Option<String>,
    pub(crate) bookmark_level: Option<BookmarkLevel>,
    pub(crate) bookmark_label: Option<String>,
    pub(crate) bookmark_state: Option<BookmarkState>,
    pub(crate) column_width_pt: Option<f32>,
    pub(crate) mix_blend_mode: BlendMode,
    pub(crate) clip_path: Option<String>,
    pub(crate) text_decoration_style: Option<TextDecorationStyle>,
    pub(crate) text_decoration_color: Option<String>,
    pub(crate) align_self: Option<AlignItemsStyle>,
    pub(crate) justify_items: Option<AlignItemsStyle>,
    pub(crate) grid_template_rows: Option<String>,
    pub(crate) grid_column: Option<String>,
    pub(crate) grid_row: Option<String>,
}

impl Default for LocalExtStyle {
    fn default() -> Self {
        Self {
            vertical_align: VerticalAlign::Top,
            table_layout: TableLayout::Auto,
            aspect_ratio: None,
            box_sizing: BoxSizing::BorderBox,
            content_raw: None,
            gyodori: None,
            jidori: None,
            gyodori_trim: None,
            spread_span: false,
            explicit_border: false,
            explicit_font_size: false,
            side_border_colors: [None, None, None, None],
            side_border_styles: [None, None, None, None],
            background_size: None,
            background_position: None,
            background_repeat: None,
            object_position: None,
            opacity: 1.0,
            z_index: None,
            line_grid: LineGrid::MatchParent,
            overflow: Overflow::Visible,
            box_shadow: None,
            transform: None,
            transform_origin: None,
            bookmark_level: None,
            bookmark_label: None,
            bookmark_state: None,
            column_width_pt: None,
            mix_blend_mode: BlendMode::Normal,
            clip_path: None,
            text_decoration_style: None,
            text_decoration_color: None,
            align_self: None,
            justify_items: None,
            grid_template_rows: None,
            grid_column: None,
            grid_row: None,
        }
    }
}

fn physical_side_index(side: &str) -> Option<usize> {
    match side {
        "top" => Some(0),
        "right" => Some(1),
        "bottom" => Some(2),
        "left" => Some(3),
        _ => None,
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            writing_mode: WritingMode::HorizontalTb,
            direction: Direction::Ltr,
            unicode_bidi: UnicodeBidi::Normal,
            lang: None,
            text_orientation: TextOrientation::Mixed,
            text_combine_upright: TextCombineUpright::None,
            text_emphasis: None,
            line_break: LineBreak::Auto,
            space_all: false,
            text_spacing_trim: TextSpacingTrim::Normal,
            text_autospace: TextAutospace::Normal,
            text_wrap: TextWrap::Wrap,
            hyphens: Hyphens::Manual,
            hanging_punctuation: HangingPunctuation::None,
            ruby_position: RubyPosition::Over,
            ruby_align: RubyAlign::SpaceAround,
            font_size_pt: 12.0,
            font_weight: 400,
            font_style: "normal".to_owned(),
            font_family: None,
            font_variant_features: Vec::new(),
            font_feature_settings: Vec::new(),
            font_variation_settings: Vec::new(),
            font_optical_sizing: FontOpticalSizing::Auto,
            line_height: None,
            text_align: TextAlign::Start,
            text_align_last: TextAlignLast::Auto,
            text_indent: None,
            white_space: "normal".to_owned(),
            color: None,
            display: Display::Inline,
            inline_size: LengthPercentage::Auto,
            block_size: LengthPercentage::Auto,
            min_inline_size: None,
            max_inline_size: None,
            min_block_size: None,
            max_block_size: None,
            margin: LogicalEdges::uniform(LengthPercentage::Zero),
            padding: LogicalEdges::uniform(LengthPercentage::Zero),
            border_width: LogicalEdges::uniform(0.0),
            page: None,
            break_before: BreakValue::Auto,
            break_after: BreakValue::Auto,
            break_inside: BreakInside::Auto,
            box_decoration_break: BoxDecorationBreak::Slice,
            orphans: 2,
            widows: 2,
            position: PositionValue::Static,
            float: FloatValue::None,
            clear: ClearValue::None,
            inset_top: None,
            inset_right: None,
            inset_bottom: None,
            inset_left: None,
            string_set: Vec::new(),
            counter_reset: Vec::new(),
            counter_set: Vec::new(),
            counter_increment: Vec::new(),
            list_style_none: false,
            list_style_type: None,
            content: ContentValue::Normal,
            column_count: None,
            column_gap_pt: None,
            column_rule: None,
            column_span: ColumnSpan::None,
            column_fill: ColumnFill::Auto,
            footnote_display: FootnoteDisplay::Block,
            footnote_policy: FootnotePolicy::Auto,
            footnote_stream: None,
            flex_direction: FlexDirectionStyle::Row,
            flex_wrap: FlexWrapStyle::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            row_gap_pt: None,
            grid_template_columns: None,
            align_items: AlignItemsStyle::Stretch,
            justify_content: JustifyContentStyle::Start,
            background_color: None,
            background_image: None,
            border_color: None,
            border_style: BorderStyle::Solid,
            border_inline_start_color: None,
            border_radius_pt: 0.0,
            border_radii_pt: [0.0; 4],
            letter_spacing_pt: 0.0,
            text_decoration_underline: false,
            text_decoration_line_through: false,
            text_underline_offset_pt: None,
            text_decoration_thickness_pt: None,
            margin_trim: MarginTrim::None,
            object_fit: ObjectFit::Fill,
            custom_properties: BTreeMap::new(),
            inherited_ext: None,
            local_ext: None,
        }
    }
}

impl ComputedStyle {
    pub(crate) fn inherited_ext_mut(&mut self) -> &mut InheritedExtStyle {
        let arc = self
            .inherited_ext
            .get_or_insert_with(|| Arc::new(InheritedExtStyle::default()));
        Arc::make_mut(arc)
    }

    pub(crate) fn local_ext_mut(&mut self) -> &mut LocalExtStyle {
        self.local_ext
            .get_or_insert_with(|| Box::new(LocalExtStyle::default()))
    }

    /// Resolved document root `font-size` in points (`rem` base; defaults to `12.0`).
    pub(crate) fn root_font_size_pt(&self) -> f32 {
        self.inherited_ext
            .as_deref()
            .map_or(12.0, |e| e.root_font_size_pt)
    }

    /// Clear `text-transform` on a temporary cloned style (used when splitting pre-formatted runs).
    pub(crate) fn clear_text_transform(&mut self) {
        if self
            .inherited_ext
            .as_deref()
            .is_some_and(|e| e.text_transform != TextTransform::None)
        {
            self.inherited_ext_mut().text_transform = TextTransform::None;
        }
    }

    /// Raw CSS `content` expression when it contains quote keywords (`open-quote`, etc.).
    pub(crate) fn content_raw(&self) -> Option<&str> {
        self.local_ext.as_deref()?.content_raw.as_deref()
    }

    /// Explicit `text-decoration-style` declared on this element, if any.
    pub(crate) fn explicit_text_decoration_style(&self) -> Option<TextDecorationStyle> {
        self.local_ext.as_deref()?.text_decoration_style
    }

    /// Return the resolved `caption-side` placement (inherited).
    pub fn caption_side(&self) -> CaptionSide {
        self.inherited_ext
            .as_deref()
            .map_or(CaptionSide::Top, |e| e.caption_side)
    }

    /// Resolved CSS `vertical-align` keyword for table cells and inline boxes.
    pub fn vertical_align(&self) -> VerticalAlign {
        self.local_ext
            .as_deref()
            .map_or(VerticalAlign::Top, |e| e.vertical_align)
    }

    /// Resolved CSS `overflow-wrap` / `word-wrap` / `word-break` wrapping policy.
    pub fn overflow_wrap(&self) -> OverflowWrap {
        self.inherited_ext
            .as_deref()
            .map_or(OverflowWrap::Normal, |e| e.overflow_wrap)
    }

    /// Whether the element declared any explicit `border*` CSS property.
    pub(crate) fn has_explicit_border(&self) -> bool {
        self.local_ext.as_deref().is_some_and(|e| e.explicit_border)
    }

    /// Whether the element declared an explicit `font-size` CSS property.
    pub(crate) fn has_explicit_font_size(&self) -> bool {
        self.local_ext
            .as_deref()
            .is_some_and(|e| e.explicit_font_size)
    }

    /// Per-side border color override (`top`, `right`, `bottom`, `left`), falling back to `self.border_color`.
    pub(crate) fn side_border_color(&self, side: &str) -> Option<&str> {
        let Some(idx) = physical_side_index(side) else {
            return self.border_color.as_deref();
        };
        self.local_ext
            .as_deref()
            .and_then(|e| e.side_border_colors[idx].as_deref())
            .or_else(|| {
                if (side == "left" && !self.writing_mode.is_vertical())
                    || (side == "top" && self.writing_mode.is_vertical())
                {
                    self.border_inline_start_color.as_deref()
                } else {
                    None
                }
            })
            .or(self.border_color.as_deref())
    }

    /// Per-side border style override (`top`, `right`, `bottom`, `left`), falling back to `self.border_style`.
    pub(crate) fn side_border_style(&self, side: &str) -> BorderStyle {
        let Some(idx) = physical_side_index(side) else {
            return self.border_style;
        };
        self.local_ext
            .as_deref()
            .and_then(|e| e.side_border_styles[idx])
            .unwrap_or(self.border_style)
    }

    pub(crate) fn set_side_border_color(&mut self, side: &str, color: String) {
        if let Some(idx) = physical_side_index(side) {
            self.local_ext_mut().side_border_colors[idx] = Some(color);
        }
    }

    pub(crate) fn set_side_border_style(&mut self, side: &str, style: BorderStyle) {
        if let Some(idx) = physical_side_index(side) {
            self.local_ext_mut().side_border_styles[idx] = Some(style);
        }
    }

    /// Return the resolved `table-layout` mode (`auto` or `fixed`).
    pub fn table_layout(&self) -> TableLayout {
        self.local_ext
            .as_deref()
            .map_or(TableLayout::Auto, |e| e.table_layout)
    }

    /// Return the resolved `border-collapse` model (`separate` or `collapse`).
    pub fn border_collapse(&self) -> BorderCollapse {
        self.inherited_ext
            .as_deref()
            .map_or(BorderCollapse::Separate, |e| e.border_collapse)
    }

    /// Return the resolved `border-spacing` `(horizontal_pt, vertical_pt)`.
    pub fn border_spacing_pt(&self) -> (f32, f32) {
        self.inherited_ext
            .as_deref()
            .map_or((0.0, 0.0), |e| e.border_spacing_pt)
    }

    /// Return the resolved `text-transform` mode.
    pub fn text_transform(&self) -> TextTransform {
        self.inherited_ext
            .as_deref()
            .map_or(TextTransform::None, |e| e.text_transform)
    }

    /// Return the resolved `visibility` mode.
    pub fn visibility(&self) -> Visibility {
        self.inherited_ext
            .as_deref()
            .map_or(Visibility::Visible, |e| e.visibility)
    }

    /// Return the resolved `aspect-ratio` (`width / height`), if explicitly set.
    pub fn aspect_ratio(&self) -> Option<f32> {
        self.local_ext.as_deref()?.aspect_ratio
    }

    /// Return the resolved CSS `box-sizing` model (`border-box` default or `content-box`).
    pub fn box_sizing(&self) -> BoxSizing {
        self.local_ext
            .as_deref()
            .map_or(BoxSizing::BorderBox, |e| e.box_sizing)
    }

    /// Return the resolved `background-size` declaration value, if explicitly set.
    pub fn background_size(&self) -> Option<&str> {
        self.local_ext.as_deref()?.background_size.as_deref()
    }

    /// Return the resolved `background-position` declaration value, if explicitly set.
    pub fn background_position(&self) -> Option<&str> {
        self.local_ext.as_deref()?.background_position.as_deref()
    }

    /// Return the resolved `background-repeat` declaration value, if explicitly set.
    pub fn background_repeat(&self) -> Option<&str> {
        self.local_ext.as_deref()?.background_repeat.as_deref()
    }

    /// Return the resolved `print-color-adjust` policy (`economy` or `exact`, inherited).
    pub fn print_color_adjust(&self) -> PrintColorAdjust {
        self.inherited_ext
            .as_deref()
            .map_or(PrintColorAdjust::Economy, |e| e.print_color_adjust)
    }

    /// Return the resolved item-level `align-self` override (`None` represents `auto`).
    pub fn align_self(&self) -> Option<AlignItemsStyle> {
        self.local_ext.as_deref()?.align_self
    }

    /// Return the resolved container `justify-items` alignment, if explicitly set.
    pub fn justify_items(&self) -> Option<AlignItemsStyle> {
        self.local_ext.as_deref()?.justify_items
    }

    /// Return the raw CSS `grid-template-rows` track definition, if explicitly set.
    pub fn grid_template_rows(&self) -> Option<&str> {
        self.local_ext.as_deref()?.grid_template_rows.as_deref()
    }

    /// Return the raw CSS `grid-column` placement expression, if explicitly set.
    pub fn grid_column(&self) -> Option<&str> {
        self.local_ext.as_deref()?.grid_column.as_deref()
    }

    /// Return the raw CSS `grid-row` placement expression, if explicitly set.
    pub fn grid_row(&self) -> Option<&str> {
        self.local_ext.as_deref()?.grid_row.as_deref()
    }

    /// Return the resolved `object-position` declaration value, if explicitly set.
    pub fn object_position(&self) -> Option<&str> {
        self.local_ext.as_deref()?.object_position.as_deref()
    }

    /// Return the resolved element `opacity` clamped to `[0.0, 1.0]` (defaults to `1.0`).
    pub fn opacity(&self) -> f32 {
        self.local_ext.as_deref().map_or(1.0, |e| e.opacity)
    }

    /// Return the resolved integer `z-index`, if explicitly set.
    pub fn z_index(&self) -> Option<i32> {
        self.local_ext.as_deref()?.z_index
    }

    /// Return the resolved commercial prepress overprint mode (`-sorane-overprint`).
    pub fn overprint(&self) -> OverprintMode {
        self.inherited_ext
            .as_deref()
            .map_or(OverprintMode::Auto, |e| e.overprint)
    }

    /// Return the resolved ISO 19593-1 PDF Processing Steps layer (`-sorane-processing-step`).
    pub fn processing_step(&self) -> Option<ProcessingStep> {
        self.inherited_ext.as_deref()?.processing_step.clone()
    }

    /// Return the resolved CSS Line Grid Mode (`line-grid: match-parent | create`).
    pub fn line_grid(&self) -> LineGrid {
        self.local_ext
            .as_deref()
            .map_or(LineGrid::MatchParent, |e| e.line_grid)
    }

    /// Return the resolved CSS Line Snap mode (`line-snap: none | baseline | contain`).
    ///
    /// Returns `None` when `line-snap` was not explicitly specified on this element or its ancestors.
    pub fn explicit_line_snap(&self) -> Option<LineSnap> {
        self.inherited_ext.as_deref()?.line_snap
    }

    /// Return the effective CSS `line-snap` mode (defaults to `LineSnap::None`).
    pub fn line_snap(&self) -> LineSnap {
        self.explicit_line_snap().unwrap_or(LineSnap::None)
    }

    /// Return an explicit baseline/line grid pitch (`pt`) set via `--sorane-baseline-grid: <length>`.
    pub fn baseline_grid_pt(&self) -> Option<f32> {
        let raw = self.custom_properties.get("--sorane-baseline-grid")?.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("none") || raw.eq_ignore_ascii_case("auto") {
            return None;
        }
        crate::css::values::parse_length_percentage(raw)
            .and_then(|l| l.to_pt(self.font_size_pt, self.root_font_size_pt(), None))
            .filter(|v| v.is_finite() && *v >= 4.0 && *v <= 144.0)
    }

    /// Return the resolved CSS `overflow` policy (`visible`, `hidden`, `clip`).
    pub fn overflow(&self) -> Overflow {
        self.local_ext
            .as_deref()
            .map_or(Overflow::Visible, |e| e.overflow)
    }

    /// Return the resolved CSS `word-spacing` adjustment in points (`pt`, default `0.0`).
    pub fn word_spacing_pt(&self) -> f32 {
        self.inherited_ext
            .as_deref()
            .map_or(0.0, |e| e.word_spacing_pt)
    }

    /// Return the raw resolved CSS `box-shadow` declaration value, if active.
    pub fn box_shadow(&self) -> Option<&str> {
        self.local_ext.as_deref()?.box_shadow.as_deref()
    }

    /// Return the raw resolved CSS 2D `transform` declaration value, if active.
    pub fn transform(&self) -> Option<&str> {
        self.local_ext.as_deref()?.transform.as_deref()
    }

    /// Return the raw resolved CSS `transform-origin` declaration value, if explicitly set.
    pub fn transform_origin(&self) -> Option<&str> {
        self.local_ext.as_deref()?.transform_origin.as_deref()
    }

    /// Return the resolved CSS GCPM `bookmark-level` (`none` or `1..=6`), if explicitly declared.
    pub fn bookmark_level(&self) -> Option<BookmarkLevel> {
        self.local_ext.as_deref()?.bookmark_level
    }

    /// Return the resolved CSS GCPM `bookmark-label` expression, if explicitly declared.
    pub fn bookmark_label(&self) -> Option<&str> {
        self.local_ext.as_deref()?.bookmark_label.as_deref()
    }

    /// Return the resolved CSS GCPM `bookmark-state` (`open` or `closed`), if explicitly declared.
    pub fn bookmark_state(&self) -> Option<BookmarkState> {
        self.local_ext.as_deref()?.bookmark_state
    }

    /// Return the resolved CSS `list-style-position` (`outside` or `inside`, inherited).
    pub fn list_style_position(&self) -> ListStylePosition {
        self.inherited_ext
            .as_deref()
            .map_or(ListStylePosition::Outside, |e| e.list_style_position)
    }

    /// Return the resolved CSS `column-width` in points (`pt`), if explicitly specified.
    pub fn column_width_pt(&self) -> Option<f32> {
        self.local_ext.as_deref()?.column_width_pt
    }

    /// Return the resolved CSS Compositing `mix-blend-mode` (default `BlendMode::Normal`).
    pub fn mix_blend_mode(&self) -> BlendMode {
        self.local_ext
            .as_deref()
            .map_or(BlendMode::Normal, |e| e.mix_blend_mode)
    }

    /// Return the raw resolved CSS `clip-path` basic shape expression, if active.
    pub fn clip_path(&self) -> Option<&str> {
        self.local_ext.as_deref()?.clip_path.as_deref()
    }

    /// Return the raw resolved CSS `text-shadow` declaration value (inherited), if active.
    pub fn text_shadow(&self) -> Option<&str> {
        self.inherited_ext.as_deref()?.text_shadow.as_deref()
    }

    /// Return the resolved JLREQ §3.1.5 paragraph-start opening bracket alignment mode
    /// (`-sorane-paragraph-start-bracket: auto | flush | half-width | full-width`, inherited).
    pub fn paragraph_start_bracket(&self) -> ParagraphStartBracket {
        self.inherited_ext
            .as_deref()
            .map_or(ParagraphStartBracket::Auto, |e| e.paragraph_start_bracket)
    }

    /// Return the JLREQ §4.1.6 heading N-line gyodori allocation (`-sorane-gyodori: <integer>`,
    /// clamped to `1..=16`, non-inherited).
    pub fn gyodori(&self) -> Option<u8> {
        self.local_ext.as_deref()?.gyodori
    }

    /// Return the JLREQ §4.1.7 jidori fixed-character-width justification target
    /// (`-sorane-jidori: <integer>`, clamped to `2..=64`, non-inherited).
    pub fn jidori(&self) -> Option<u16> {
        self.local_ext.as_deref()?.jidori
    }

    /// Return whether a `-sorane-gyodori` heading trims its leading blank grid lines when placed
    /// at the start of a page or column band (JLREQ §4.1.4 / §4.1.6).
    ///
    /// Enabled by `-sorane-gyodori-trim: auto | start` or CSS `margin-trim: block | block-start`;
    /// defaults to `false` to preserve symmetric N-line centered allocation unless requested.
    pub fn gyodori_trim(&self) -> bool {
        if let Some(explicit) = self.local_ext.as_deref().and_then(|e| e.gyodori_trim) {
            return explicit;
        }
        matches!(self.margin_trim, MarginTrim::Block | MarginTrim::BlockStart)
    }

    /// Return the resolved CSS `text-decoration-style` (`solid` | `double` | `dotted` | `dashed` | `wavy`).
    pub fn text_decoration_style(&self) -> TextDecorationStyle {
        self.local_ext
            .as_deref()
            .and_then(|e| e.text_decoration_style)
            .unwrap_or(TextDecorationStyle::Solid)
    }

    /// Return the resolved CSS `text-decoration-color` raw CSS color string, if explicitly set.
    pub fn text_decoration_color(&self) -> Option<&str> {
        self.local_ext.as_deref()?.text_decoration_color.as_deref()
    }

    /// Return the resolved CSS `text-underline-position` (`auto` | `under` | `left` | `right` | `under left` | `under right`, inherited).
    pub fn text_underline_position(&self) -> TextUnderlinePosition {
        self.inherited_ext
            .as_deref()
            .map_or(TextUnderlinePosition::Auto, |e| e.text_underline_position)
    }

    /// Return the resolved CSS `text-emphasis-position` (`over right` | `over left` | `under right` | `under left`, inherited).
    pub fn text_emphasis_position(&self) -> TextEmphasisPosition {
        self.inherited_ext
            .as_deref()
            .map_or(TextEmphasisPosition::OverRight, |e| {
                e.text_emphasis_position
            })
    }

    /// Return the resolved CSS `text-emphasis-color` raw CSS color string (inherited), if explicitly set.
    pub fn text_emphasis_color(&self) -> Option<&str> {
        self.inherited_ext
            .as_deref()?
            .text_emphasis_color
            .as_deref()
    }

    /// Return the resolved CSS Ruby `ruby-overhang` mode (`auto` | `none`, inherited).
    pub fn ruby_overhang(&self) -> RubyOverhang {
        self.inherited_ext
            .as_deref()
            .map_or(RubyOverhang::Auto, |e| e.ruby_overhang)
    }

    /// Return the resolved CSS Ruby `ruby-merge` mode (`separate` | `collapse` | `auto`, inherited).
    pub fn ruby_merge(&self) -> RubyMerge {
        self.inherited_ext
            .as_deref()
            .map_or(RubyMerge::Separate, |e| e.ruby_merge)
    }

    /// Return whether automatic warichu surrounding brackets (`（` / `）`, JLREQ §3.4.3) are
    /// enabled via `-sorane-warichu-brackets: auto` (inherited, default `false`).
    pub fn warichu_brackets(&self) -> bool {
        self.inherited_ext
            .as_deref()
            .is_some_and(|e| e.warichu_brackets)
    }

    /// Return the minimum character count for a paragraph's final line (`-sorane-widow-chars`,
    /// clamped to `2..=6`, or `0` when disabled, inherited).
    pub fn widow_chars(&self) -> u8 {
        self.inherited_ext.as_deref().map_or(0, |e| e.widow_chars)
    }

    /// Return the resolved Japanese punctuation spacing preset (`-sorane-mojigumi-preset`, inherited).
    pub fn mojigumi_preset(&self) -> MojigumiPreset {
        self.inherited_ext
            .as_deref()
            .map_or(MojigumiPreset::Standard, |e| e.mojigumi_preset)
    }

    /// Return whether this block/figure spans across both facing pages of a spread
    /// (`-sorane-spread-span: both`, non-inherited).
    pub fn spread_span(&self) -> bool {
        self.local_ext.as_deref().is_some_and(|e| e.spread_span)
    }

    /// Return the resolved `quotes` pairs for `open-quote` / `close-quote`.
    pub fn quotes(&self) -> Vec<(String, String)> {
        if let Some(ext) = self.inherited_ext.as_deref() {
            match &ext.quotes {
                QuotesValue::None => return Vec::new(),
                QuotesValue::Pairs(pairs) if !pairs.is_empty() => return pairs.clone(),
                QuotesValue::Auto | QuotesValue::Pairs(_) => {}
            }
        }
        let is_ja = self.lang.as_deref().is_some_and(|l| {
            l.split('-')
                .next()
                .is_some_and(|sub| sub.eq_ignore_ascii_case("ja"))
        });
        if is_ja {
            vec![
                ("「".to_owned(), "」".to_owned()),
                ("『".to_owned(), "』".to_owned()),
            ]
        } else {
            vec![
                ("\u{201C}".to_owned(), "\u{201D}".to_owned()),
                ("\u{2018}".to_owned(), "\u{2019}".to_owned()),
            ]
        }
    }

    /// Merge `font-variant-*` and `font-feature-settings` into a canonical OpenType feature list
    /// where explicit `font-feature-settings` takes precedence per CSS Fonts Level 3/4.
    pub fn resolved_font_features(&self) -> Vec<OpenTypeFeature> {
        if self.font_variant_features.is_empty() && self.font_feature_settings.is_empty() {
            return Vec::new();
        }
        let mut combined =
            Vec::with_capacity(self.font_variant_features.len() + self.font_feature_settings.len());
        combined.extend_from_slice(&self.font_variant_features);
        combined.extend_from_slice(&self.font_feature_settings);
        canonicalize_features(&combined)
    }

    /// Inherit style for leaf text boxes, skipping user `--*` custom properties that text nodes
    /// never evaluate so large `:root` custom property sets are not duplicated onto every text box.
    pub(crate) fn inherit_for_text(parent: &Self) -> Self {
        let mut style = Self::inherit_from(parent);
        style
            .custom_properties
            .retain(|k, _| k.starts_with("--sorane-"));
        style
    }

    pub(crate) fn inherit_from(parent: &Self) -> Self {
        Self {
            writing_mode: parent.writing_mode,
            direction: parent.direction,
            lang: parent.lang.clone(),
            text_orientation: parent.text_orientation,
            text_combine_upright: parent.text_combine_upright,
            text_emphasis: parent.text_emphasis.clone(),
            line_break: parent.line_break,
            space_all: parent.space_all,
            text_spacing_trim: parent.text_spacing_trim,
            text_autospace: parent.text_autospace,
            text_wrap: parent.text_wrap,
            hyphens: parent.hyphens,
            hanging_punctuation: parent.hanging_punctuation,
            ruby_position: parent.ruby_position,
            ruby_align: parent.ruby_align,
            font_size_pt: parent.font_size_pt,
            font_weight: parent.font_weight,
            font_style: parent.font_style.clone(),
            font_family: parent.font_family.clone(),
            font_variant_features: parent.font_variant_features.clone(),
            font_feature_settings: parent.font_feature_settings.clone(),
            font_variation_settings: parent.font_variation_settings.clone(),
            font_optical_sizing: parent.font_optical_sizing,
            line_height: parent.line_height.clone(),
            text_align: parent.text_align,
            text_align_last: parent.text_align_last,
            text_indent: parent.text_indent,
            white_space: parent.white_space.clone(),
            color: parent.color.clone(),
            letter_spacing_pt: parent.letter_spacing_pt,
            text_decoration_underline: parent.text_decoration_underline,
            text_decoration_line_through: parent.text_decoration_line_through,
            text_underline_offset_pt: parent.text_underline_offset_pt,
            text_decoration_thickness_pt: parent.text_decoration_thickness_pt,
            list_style_none: parent.list_style_none,
            list_style_type: parent.list_style_type.clone(),
            orphans: parent.orphans,
            widows: parent.widows,
            custom_properties: parent.custom_properties.clone(),
            inherited_ext: parent.inherited_ext.clone(),
            ..Self::default()
        }
    }
}

/// CSS `vertical-align` keyword for table cells.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum VerticalAlign {
    /// Align cell content to the top edge (default).
    #[default]
    Top,
    /// Vertically center cell content within the row height.
    Middle,
    /// Align cell content to the bottom edge.
    Bottom,
    /// Align to text baseline.
    Baseline,
}

/// CSS `overflow-wrap` / `word-wrap` / `word-break` wrapping policy.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum OverflowWrap {
    /// Normal word/character boundary breaking.
    #[default]
    Normal,
    /// Break long unbreakable words when they would overflow the line box.
    BreakWord,
    /// Allow breaking at any grapheme boundary to prevent overflow.
    Anywhere,
}

/// CSS Line Grid Module Level 1 `line-grid` mode.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum LineGrid {
    /// Inherit the enclosing container's line grid (default).
    #[default]
    MatchParent,
    /// Establish a new baseline/line grid from this container's resolved line height.
    Create,
}

/// CSS Line Grid Module Level 1 `line-snap` alignment policy.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum LineSnap {
    /// Do not snap line boxes to a baseline grid (default).
    #[default]
    None,
    /// Snap each line's dominant baseline to the next grid line.
    Baseline,
    /// Center each line box within the minimum span of grid lines that contains it.
    Contain,
}

/// CSS `overflow` clipping policy for print containers.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Overflow {
    /// Content may extend beyond the container padding box (default).
    #[default]
    Visible,
    /// Clip child content to the container border-radius box.
    Hidden,
    /// Clip child content strictly to the container box without scrolling.
    Clip,
}

/// CSS GCPM Level 3 `bookmark-level` value.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BookmarkLevel {
    /// Suppress PDF outline/bookmark generation for this element (even on `h1`–`h6`).
    None,
    /// Generate a PDF outline/bookmark at hierarchical level `1..=6`.
    Level(u8),
}

/// CSS GCPM Level 3 `bookmark-state` initial expansion state.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BookmarkState {
    /// Display child bookmarks expanded initially.
    Open,
    /// Display child bookmarks collapsed initially.
    Closed,
}

/// CSS Lists Level 3 `list-style-position` marker placement.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ListStylePosition {
    /// Place marker outside the principal list-item block box (default).
    #[default]
    Outside,
    /// Flow marker inline at the start of the list item's first line.
    Inside,
}

/// CSS Compositing and Blending Level 1 `mix-blend-mode` (PDF `/BM`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlendMode {
    /// Default source-over compositing (`/Normal`).
    #[default]
    Normal,
    /// Multiply ink/color channels (`/Multiply`).
    Multiply,
    /// Screen blend (`/Screen`).
    Screen,
    /// Overlay blend (`/Overlay`).
    Overlay,
    /// Darken blend (`/Darken`).
    Darken,
    /// Lighten blend (`/Lighten`).
    Lighten,
    /// Color dodge (`/ColorDodge`).
    ColorDodge,
    /// Color burn (`/ColorBurn`).
    ColorBurn,
    /// Hard light (`/HardLight`).
    HardLight,
    /// Soft light (`/SoftLight`).
    SoftLight,
    /// Difference (`/Difference`).
    Difference,
    /// Exclusion (`/Exclusion`).
    Exclusion,
    /// Hue (`/Hue`).
    Hue,
    /// Saturation (`/Saturation`).
    Saturation,
    /// Color (`/Color`).
    Color,
    /// Luminosity (`/Luminosity`).
    Luminosity,
}

impl BlendMode {
    /// Parse a CSS `mix-blend-mode` keyword (case-insensitive).
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "normal" => Some(Self::Normal),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "overlay" => Some(Self::Overlay),
            "darken" => Some(Self::Darken),
            "lighten" => Some(Self::Lighten),
            "color-dodge" => Some(Self::ColorDodge),
            "color-burn" => Some(Self::ColorBurn),
            "hard-light" => Some(Self::HardLight),
            "soft-light" => Some(Self::SoftLight),
            "difference" => Some(Self::Difference),
            "exclusion" => Some(Self::Exclusion),
            "hue" => Some(Self::Hue),
            "saturation" => Some(Self::Saturation),
            "color" => Some(Self::Color),
            "luminosity" => Some(Self::Luminosity),
            _ => None,
        }
    }

    /// Return `true` when this is the default `Normal` blend mode.
    pub fn is_normal(self) -> bool {
        self == Self::Normal
    }
}

/// JLREQ §3.1.5 paragraph-start opening bracket treatment (`-sorane-paragraph-start-bracket`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum ParagraphStartBracket {
    /// Follow standard `text-indent` + `text-spacing-trim` rules (`auto`).
    #[default]
    Auto,
    /// Suppress first-line indent and half-width-trim the leading opening bracket so its ink
    /// aligns flush with the start edge (天付き / `flush`, common for Japanese dialogue lines).
    Flush,
    /// Keep `text-indent` and half-width-trim the leading opening bracket (1字下げ半角起こし / `half-width`).
    HalfWidth,
    /// Keep `text-indent` and preserve full-width leading blank on the opening bracket (1字下げ全角取り / `full-width`).
    FullWidth,
}

impl ParagraphStartBracket {
    /// Parse a CSS `-sorane-paragraph-start-bracket` keyword.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "auto" => Some(Self::Auto),
            "flush" | "ten-tsuki" => Some(Self::Flush),
            "half-width" | "half" => Some(Self::HalfWidth),
            "full-width" | "full" => Some(Self::FullWidth),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Flush => "flush",
            Self::HalfWidth => "half-width",
            Self::FullWidth => "full-width",
        }
    }
}

/// CSS Text Decoration 3/4 `text-decoration-style` line style (JLREQ §3.3.10 傍線線種).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextDecorationStyle {
    /// Single solid line (`solid`).
    #[default]
    Solid,
    /// Twin parallel lines (`double`, 二重傍線).
    Double,
    /// Dotted line (`dotted`, 点線傍線).
    Dotted,
    /// Dashed line (`dashed`, 破線傍線).
    Dashed,
    /// Smooth periodic wave (`wavy`, 波線傍線).
    Wavy,
}

impl TextDecorationStyle {
    /// Parse a CSS `text-decoration-style` keyword.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "solid" => Some(Self::Solid),
            "double" => Some(Self::Double),
            "dotted" => Some(Self::Dotted),
            "dashed" => Some(Self::Dashed),
            "wavy" => Some(Self::Wavy),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Double => "double",
            Self::Dotted => "dotted",
            Self::Dashed => "dashed",
            Self::Wavy => "wavy",
        }
    }
}

/// CSS Text Decoration 3/4 `text-underline-position` (JLREQ §3.3.10 左右傍線・下線位置).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextUnderlinePosition {
    /// Default UA position (`auto` / `from-font`: below baseline in horizontal, right side in vertical).
    #[default]
    Auto,
    /// Below descenders in horizontal (`under`).
    Under,
    /// Left side in vertical writing (`left`, 左傍線).
    Left,
    /// Right side in vertical writing (`right`, 右傍線).
    Right,
    /// Below descenders in horizontal + left side in vertical (`under left`).
    UnderLeft,
    /// Below descenders in horizontal + right side in vertical (`under right`).
    UnderRight,
}

impl TextUnderlinePosition {
    /// Parse a CSS `text-underline-position` value.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut has_under = false;
        let mut has_left = false;
        let mut has_right = false;
        let mut matched = false;
        let mut buf = [0u8; 32];
        for tok in raw.split_ascii_whitespace() {
            let Some(lower) = trimmed_ascii_lower_buf(tok, &mut buf) else {
                continue;
            };
            match lower {
                "auto" | "from-font" => {
                    matched = true;
                }
                "under" => {
                    has_under = true;
                    matched = true;
                }
                "left" => {
                    has_left = true;
                    has_right = false;
                    matched = true;
                }
                "right" => {
                    has_right = true;
                    has_left = false;
                    matched = true;
                }
                _ => {}
            }
        }
        if !matched {
            return None;
        }
        Some(match (has_under, has_left, has_right) {
            (true, true, _) => Self::UnderLeft,
            (true, false, true) => Self::UnderRight,
            (true, false, false) => Self::Under,
            (false, true, _) => Self::Left,
            (false, false, true) => Self::Right,
            (false, false, false) => Self::Auto,
        })
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Under => "under",
            Self::Left => "left",
            Self::Right => "right",
            Self::UnderLeft => "under left",
            Self::UnderRight => "under right",
        }
    }

    /// Whether vertical underline (傍線) should be placed on the left side of the column.
    pub fn vertical_is_left(self) -> bool {
        matches!(self, Self::Left | Self::UnderLeft)
    }

    /// Whether horizontal underline should drop below descenders (`under`).
    pub fn horizontal_is_under(self) -> bool {
        matches!(self, Self::Under | Self::UnderLeft | Self::UnderRight)
    }
}

/// CSS Text Decoration 3/4 `text-emphasis-position` (JLREQ §3.3.9 圏点位置).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TextEmphasisPosition {
    /// Above text in horizontal, right side in vertical (`over right`, JLREQ default).
    #[default]
    OverRight,
    /// Above text in horizontal, left side in vertical (`over left`).
    OverLeft,
    /// Below text in horizontal, right side in vertical (`under right`).
    UnderRight,
    /// Below text in horizontal, left side in vertical (`under left`).
    UnderLeft,
}

impl TextEmphasisPosition {
    /// Parse a CSS `text-emphasis-position` value (accepts 1 or 2 tokens in either order).
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut is_under = false;
        let mut is_left = false;
        let mut matched = false;
        let mut buf = [0u8; 32];
        for tok in raw.split_ascii_whitespace() {
            let Some(lower) = trimmed_ascii_lower_buf(tok, &mut buf) else {
                continue;
            };
            match lower {
                "over" => {
                    is_under = false;
                    matched = true;
                }
                "under" => {
                    is_under = true;
                    matched = true;
                }
                "right" => {
                    is_left = false;
                    matched = true;
                }
                "left" => {
                    is_left = true;
                    matched = true;
                }
                _ => {}
            }
        }
        if !matched {
            return None;
        }
        Some(match (is_under, is_left) {
            (false, false) => Self::OverRight,
            (false, true) => Self::OverLeft,
            (true, false) => Self::UnderRight,
            (true, true) => Self::UnderLeft,
        })
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::OverRight => "over right",
            Self::OverLeft => "over left",
            Self::UnderRight => "under right",
            Self::UnderLeft => "under left",
        }
    }

    /// Whether horizontal emphasis marks are placed below the baseline (`under`).
    pub fn horizontal_is_under(self) -> bool {
        matches!(self, Self::UnderRight | Self::UnderLeft)
    }

    /// Whether vertical emphasis marks are placed on the left side of the column (`left`).
    pub fn vertical_is_left(self) -> bool {
        matches!(self, Self::OverLeft | Self::UnderLeft)
    }
}

/// CSS Ruby `ruby-overhang` policy (JLREQ §3.3.3 ルビはみ出し掛け込み制御).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum RubyOverhang {
    /// Allow JLREQ §3.3.3 ruby overhang onto eligible adjacent kana/ideographs (`auto`).
    #[default]
    Auto,
    /// Prohibit ruby overhang onto adjacent characters (`none`).
    None,
}

impl RubyOverhang {
    /// Parse a CSS `ruby-overhang` value.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "auto" => Some(Self::Auto),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
        }
    }
}

/// CSS Ruby `ruby-merge` policy (JLREQ §3.3.5 モノルビ / グループルビ / 熟語ルビ切替).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum RubyMerge {
    /// Keep each `<rb>`/`<rt>` pair separate (`separate`, mono-ruby).
    #[default]
    Separate,
    /// Merge all `<rb>`/`<rt>` pairs inside `<ruby>` into a single group ruby (`collapse`).
    Collapse,
    /// Jukugo-ruby (`auto`): keep mono-ruby when every `<rt>` fits its `<rb>`, merging across
    /// bases when any `<rt>` overflows its base character.
    Auto,
}

impl RubyMerge {
    /// Parse a CSS `ruby-merge` value.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "separate" => Some(Self::Separate),
            "collapse" => Some(Self::Collapse),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Separate => "separate",
            Self::Collapse => "collapse",
            Self::Auto => "auto",
        }
    }
}

/// Japanese punctuation spacing preset (`-sorane-mojigumi-preset`, DTP 文字組みアキ量設定).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MojigumiPreset {
    /// Default JLREQ spacing behavior (`standard`).
    #[default]
    Standard,
    /// Trim all fullwidth punctuation to half-width (`yakumono-hankaku` / 約物半角).
    YakumonoHankaku,
    /// Standard Japanese prose: half-width line-end punctuation & 1-em+half-width opening bracket
    /// (`gyomatsu-hankaku` / 行末約物半角).
    GyomatsuHankaku,
    /// Traditional fullwidth book setting without punctuation squeezing (`gyomatsu-zenkaku` / 行末約物全角).
    GyomatsuZenkaku,
}

impl MojigumiPreset {
    /// Parse a CSS `-sorane-mojigumi-preset` keyword.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "standard" | "default" | "normal" => Some(Self::Standard),
            "yakumono-hankaku" | "hankaku" => Some(Self::YakumonoHankaku),
            "gyomatsu-hankaku" => Some(Self::GyomatsuHankaku),
            "gyomatsu-zenkaku" | "zenkaku" => Some(Self::GyomatsuZenkaku),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::YakumonoHankaku => "yakumono-hankaku",
            Self::GyomatsuHankaku => "gyomatsu-hankaku",
            Self::GyomatsuZenkaku => "gyomatsu-zenkaku",
        }
    }
}

/// `@page` margin-box running-header overflow fit strategy (`-sorane-running-fit` / `text-overflow`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunningFit {
    /// Draw at authored size without fitting (`none`).
    #[default]
    None,
    /// Smoothly scale down (down to 70% of authored size) when text exceeds margin box width/height (`shrink`).
    Shrink,
    /// Truncate at grapheme/char boundary with trailing `…` when text exceeds margin box width/height (`ellipsis`).
    Ellipsis,
}

impl RunningFit {
    /// Parse a CSS `-sorane-running-fit` keyword.
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "none" | "clip" => Some(Self::None),
            "shrink" | "scale" | "auto" => Some(Self::Shrink),
            "ellipsis" => Some(Self::Ellipsis),
            _ => None,
        }
    }
}

/// CSS Box Sizing Level 3 `box-sizing` box dimension calculation model.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoxSizing {
    /// `width` / `height` include padding and borders (`border-box`, default for print layout).
    #[default]
    BorderBox,
    /// `width` / `height` apply to the content box; padding and borders add to outer dimensions (`content-box`).
    ContentBox,
}

impl BoxSizing {
    /// Parse a CSS `box-sizing` keyword (`border-box` or `content-box`).
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "border-box" => Some(Self::BorderBox),
            "content-box" => Some(Self::ContentBox),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::BorderBox => "border-box",
            Self::ContentBox => "content-box",
        }
    }
}

/// CSS Color Adjust Level 1 `print-color-adjust` / `-webkit-print-color-adjust` policy.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrintColorAdjust {
    /// Allow the user agent to adjust colors/backgrounds for print output (`economy`, default).
    #[default]
    Economy,
    /// Preserve authored colors and backgrounds verbatim in print output (`exact`).
    Exact,
}

impl PrintColorAdjust {
    /// Parse a CSS `print-color-adjust` keyword (`economy` or `exact`).
    pub fn parse_css(raw: &str) -> Option<Self> {
        let mut buf = [0u8; 32];
        match trimmed_ascii_lower_buf(raw, &mut buf)? {
            "economy" => Some(Self::Economy),
            "exact" => Some(Self::Exact),
            _ => None,
        }
    }

    /// Return the canonical CSS keyword string.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Economy => "economy",
            Self::Exact => "exact",
        }
    }
}

/// Apply CSS `text-transform` to a text slice.
pub(crate) fn apply_text_transform(text: &str, tf: TextTransform) -> String {
    match tf {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut at_word_start = true;
            for ch in text.chars() {
                if ch.is_alphanumeric() {
                    if at_word_start && ch.is_alphabetic() {
                        for uc in ch.to_uppercase() {
                            out.push(uc);
                        }
                    } else {
                        out.push(ch);
                    }
                    at_word_start = false;
                } else {
                    out.push(ch);
                    at_word_start = true;
                }
            }
            out
        }
        TextTransform::FullWidth => {
            let mut out = String::with_capacity(text.len());
            for ch in text.chars() {
                if ch == ' ' {
                    out.push('\u{3000}');
                } else if ('!'..='~').contains(&ch) {
                    out.push(char::from_u32(ch as u32 + 0xFEE0).unwrap_or(ch));
                } else {
                    out.push(ch);
                }
            }
            out
        }
    }
}

/// Resolved pseudo-element styles attached to a DOM element.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PseudoStyles {
    /// `::before`
    pub before: Option<ComputedStyle>,
    /// `::after`
    pub after: Option<ComputedStyle>,
    /// `::footnote-call`
    pub footnote_call: Option<ComputedStyle>,
    /// `::footnote-marker`
    pub footnote_marker: Option<ComputedStyle>,
    /// `::first-letter` (editorial drop caps / initial caps)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_letter: Option<ComputedStyle>,
    /// `::first-line` (opening-line typographic emphasis)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line: Option<ComputedStyle>,
}

/// Computed styles for every node in a [`crate::dom::Dom`] arena.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StyledTree {
    /// Computed style per [`NodeId`] (indexed by `id.0`).
    pub styles: Vec<ComputedStyle>,
    /// Optional pseudo-element styles per [`NodeId`].
    pub pseudos: Vec<PseudoStyles>,
}

impl StyledTree {
    /// Look up the computed style for `id`.
    pub fn style(&self, id: NodeId) -> &ComputedStyle {
        &self.styles[id.0]
    }

    /// Look up pseudo-element styles for `id`.
    pub fn pseudo(&self, id: NodeId) -> &PseudoStyles {
        &self.pseudos[id.0]
    }
}
