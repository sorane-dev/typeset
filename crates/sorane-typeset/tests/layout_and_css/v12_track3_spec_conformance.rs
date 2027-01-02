// SPDX-License-Identifier: MIT OR Apache-2.0

//! Track 3 (v1.2) spec-to-cascade conformance test.
//!
//! Guards against drift between `docs/css-typesetting-spec.md` and the CSS cascade/paged-media
//! parsers by verifying that every property documented under `### 対応プロパティ一覧` is
//! explicitly classified as either implemented in `src/` or intentionally graceful-default.

use std::collections::BTreeSet;

use sorane_typeset::{
    css::MarginBoxType,
    prepare_document,
    style::{
        BorderCollapse, CaptionSide, Direction, FootnoteDisplay, Hyphens, RubyAlign, RubyPosition,
        TableLayout, TextAlign, TextTransform, TextWrap, UnicodeBidi, VerticalAlign, Visibility,
        WritingMode,
    },
};

const SPEC_MD: &str = include_str!("../../../../docs/css-typesetting-spec.md");

/// Properties implemented directly in `style/cascade.rs` or `@page` / `css/` descriptors.
const IMPLEMENTED_PROPERTIES: &[&str] = &[
    "align-items",
    "aspect-ratio",
    "background",
    "background-color",
    "background-image",
    "bleed",
    "block-size",
    "bookmark-label",
    "bookmark-level",
    "bookmark-state",
    "border*",
    "border-collapse",
    "border-radius",
    "border-spacing",
    "border-style",
    "bottom",
    "box-decoration-break",
    "box-shadow",
    "break-after",
    "break-before",
    "break-inside",
    "caption-side",
    "clear",
    "clip-path",
    "color",
    "column-count",
    "column-fill",
    "column-gap",
    "column-rule",
    "column-span",
    "column-width",
    "content",
    "counter-increment",
    "counter-reset",
    "counter-set",
    "direction",
    "display",
    "flex",
    "flex-direction",
    "flex-wrap",
    "float",
    "font",
    "font-family",
    "font-feature-settings",
    "font-optical-sizing",
    "font-size",
    "font-style",
    "font-variant*",
    "font-variation-settings",
    "font-weight",
    "footnote-display",
    "footnote-policy",
    "gap",
    "grid-template-columns",
    "hanging-punctuation",
    "height",
    "hyphens",
    "inline-size",
    "inset*",
    "justify-content",
    "lang", // HTML attribute referenced in the vertical-mode section
    "left",
    "letter-spacing",
    "line-break",
    "line-grid",
    "line-height",
    "line-snap",
    "list-style",
    "list-style-position",
    "list-style-type",
    "margin*",
    "margin-trim",
    "marks",
    "max-block-size",
    "max-height",
    "max-inline-size",
    "max-width",
    "min-block-size",
    "min-height",
    "min-inline-size",
    "min-width",
    "mix-blend-mode",
    "object-fit",
    "orphans",
    "overflow",
    "overflow-wrap",
    "padding*",
    "page",
    "position",
    "quotes",
    "right",
    "row-gap",
    "size",
    "string-set",
    "table-layout",
    "text-align",
    "text-align-last",
    "text-autospace",
    "text-combine-upright",
    "text-decoration*",
    "text-emphasis",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-indent",
    "text-orientation",
    "text-shadow",
    "text-spacing-trim",
    "text-transform",
    "text-underline-position",
    "text-wrap",
    "top",
    "transform",
    "transform-origin",
    "unicode-bidi",
    "vertical-align",
    "visibility",
    "white-space",
    "widows",
    "width",
    "word-break",
    "word-spacing",
    "writing-mode",
];

/// Properties explicitly accepted under the graceful-default subset (no runtime error,
/// awaiting dedicated layout behavior or intentionally defaulted in print output).
const GRACEFUL_DEFAULT_PROPERTIES: &[&str] = &[
    "align-self",
    "background-position",
    "background-repeat",
    "background-size",
    "box-sizing",
    "grid-column",
    "grid-row",
    "grid-template-rows",
    "justify-items",
    "opacity",
    "place-items",
    "print-color-adjust",
    "z-index",
];

fn extract_top_level_spec_tokens(spec: &str) -> BTreeSet<String> {
    let start = spec
        .find("### 対応プロパティ一覧")
        .expect("spec must contain 対応プロパティ一覧 section");
    let end = spec[start..]
        .find("### 画面専用プロパティの扱い")
        .map(|off| start + off)
        .expect("spec must contain 画面専用プロパティの扱い section");
    let section = &spec[start..end];

    // Strip full-width parenthetical value lists `（...）` and bracketed notes `[...]`.
    let mut cleaned = String::with_capacity(section.len());
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for ch in section.chars() {
        match ch {
            '（' => paren_depth += 1,
            '）' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if paren_depth == 0 && bracket_depth == 0 => cleaned.push(ch),
            _ => {}
        }
    }

    let mut tokens = BTreeSet::new();
    let mut rest = cleaned.as_str();
    while let Some(open) = rest.find('`') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('`') else {
            break;
        };
        let tok = &after_open[..close];
        rest = &after_open[close + 1..];
        if !tok.is_empty()
            && tok.starts_with(|c: char| c.is_ascii_lowercase())
            && tok
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '*')
        {
            tokens.insert(tok.to_owned());
        }
    }
    tokens
}

#[test]
fn spec_documented_css_properties_are_accounted_for() {
    let tokens = extract_top_level_spec_tokens(SPEC_MD);
    assert!(
        tokens.len() >= 100,
        "expected >= 100 documented properties, found {}",
        tokens.len()
    );

    let impl_set: BTreeSet<&str> = IMPLEMENTED_PROPERTIES.iter().copied().collect();
    let default_set: BTreeSet<&str> = GRACEFUL_DEFAULT_PROPERTIES.iter().copied().collect();

    let cascade_src = include_str!("../../src/style/cascade.rs");
    let properties_src = include_str!("../../src/style/properties.rs");
    let page_src = include_str!("../../src/style/page.rs");
    let css_mod_src = include_str!("../../src/css/mod.rs");
    let css_values_src = include_str!("../../src/css/values.rs");
    let parser_src =
        format!("{cascade_src}\n{properties_src}\n{page_src}\n{css_mod_src}\n{css_values_src}");

    // Ensure every implemented property is actually matched in cascade/css parsers.
    for prop in &impl_set {
        if *prop == "lang" {
            continue;
        }
        let needle = if let Some(prefix) = prop.strip_suffix('*') {
            format!("\"{prefix}")
        } else {
            format!("\"{prop}\"")
        };
        assert!(
            parser_src.contains(&needle),
            "IMPLEMENTED_PROPERTIES entry `{prop}` was not found as {needle} in cascade/css parser"
        );
    }

    // Ensure every token in the spec is classified and no overlap exists.
    for tok in &tokens {
        let in_impl = impl_set.contains(tok.as_str());
        let in_def = default_set.contains(tok.as_str());
        assert!(
            in_impl ^ in_def,
            "spec token `{tok}` must be in exactly one of IMPLEMENTED_PROPERTIES ({in_impl}) or GRACEFUL_DEFAULT_PROPERTIES ({in_def})"
        );
    }

    // Ensure no stale entries remain in the allowlists after spec edits.
    for prop in impl_set.union(&default_set) {
        assert!(
            tokens.contains(*prop),
            "conformance list entry `{prop}` is no longer present in docs/css-typesetting-spec.md"
        );
    }
}

#[test]
fn cascade_roundtrip_smoke_for_core_and_v12_properties() {
    let html = r#"<!doctype html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
@page {
    size: A5;
    margin: 18mm 14mm;
    bleed: 3mm;
    marks: crop cross;
    @top-center { content: "Spec Smoke"; }
}
html { writing-mode: vertical-rl; }
table.sample {
    table-layout: fixed;
    border-collapse: separate;
    border-spacing: 6pt 4pt;
    caption-side: bottom;
}
td.mid { vertical-align: middle; }
p.styled {
    text-transform: uppercase;
    white-space: pre-line;
    text-align: justify;
    text-wrap: pretty;
    hyphens: auto;
    quotes: "«" "»";
    visibility: hidden;
    aspect-ratio: 16 / 9;
    column-count: 2;
    direction: rtl;
    unicode-bidi: isolate;
}
span.fn { float: footnote; footnote-display: inline; }
rtc.under { ruby-position: under; ruby-align: space-between; }
</style>
</head>
<body>
<table class="sample"><tbody><tr><td class="mid">Cell</td></tr></tbody></table>
<p class="styled">Hello<span class="fn">Note</span></p>
<ruby>漢<rtc class="under">かん</rtc></ruby>
</body>
</html>"#;

    let doc = prepare_document(html, &[]);
    assert_eq!(doc.reading_progression, WritingMode::VerticalRl);

    let pm = doc.page_masters.resolve(None, 1, false, true);
    assert!((pm.bleed_pt - 3.0 * 72.0 / 25.4).abs() < 0.25);
    assert!(pm.marks.crop && pm.marks.cross);
    assert!(pm.margin_boxes.contains_key(&MarginBoxType::TopCenter));

    let find_by_class = |cls: &str| {
        doc.box_tree
            .boxes
            .iter()
            .find(|b| b.dom_node.is_some_and(|nid| doc.dom.has_class(nid, cls)))
            .unwrap_or_else(|| panic!("missing box with class .{cls}"))
    };

    let table = find_by_class("sample");
    assert_eq!(table.style.table_layout(), TableLayout::Fixed);
    assert_eq!(table.style.border_collapse(), BorderCollapse::Separate);
    let (hs, vs) = table.style.border_spacing_pt();
    assert!((hs - 6.0).abs() < 0.1 && (vs - 4.0).abs() < 0.1);
    assert_eq!(table.style.caption_side(), CaptionSide::Bottom);

    let td = find_by_class("mid");
    assert_eq!(td.style.vertical_align(), VerticalAlign::Middle);

    let p = find_by_class("styled");
    assert_eq!(p.style.text_transform(), TextTransform::Uppercase);
    assert_eq!(p.style.text_align, TextAlign::Justify);
    assert_eq!(p.style.text_wrap, TextWrap::Pretty);
    assert_eq!(p.style.hyphens, Hyphens::Auto);
    assert_eq!(p.style.visibility(), Visibility::Hidden);
    assert_eq!(p.style.column_count, Some(2));
    assert_eq!(p.style.direction, Direction::Rtl);
    assert_eq!(p.style.unicode_bidi, UnicodeBidi::Isolate);
    assert_eq!(p.style.white_space, "pre-line");
    assert_eq!(p.style.quotes(), vec![("«".to_owned(), "»".to_owned())]);
    let ar = p.style.aspect_ratio().expect("aspect-ratio parsed");
    assert!((ar - (16.0 / 9.0)).abs() < 0.01);

    let fn_box = find_by_class("fn");
    assert_eq!(fn_box.style.footnote_display, FootnoteDisplay::Inline);

    let rtc = find_by_class("under");
    assert_eq!(rtc.style.ruby_position, RubyPosition::Under);
    assert_eq!(rtc.style.ruby_align, RubyAlign::SpaceBetween);
}
