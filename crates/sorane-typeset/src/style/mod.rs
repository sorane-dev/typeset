// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS cascade, logical-axis normalization, pseudo-element resolution, and `@page` master selection.

mod cascade;
mod font_shorthand;
mod page;
mod properties;
mod types;

use crate::css::{Stylesheet, parse_stylesheet};

pub use cascade::compute_styles;
pub use page::{
    MarginBoxBorder, MarginBoxDecorations, MarkStyle, PageMarks, PageMasterSet,
    ResolvedFootnoteArea, ResolvedMarginBox, ResolvedPageMaster,
};
pub(crate) use types::apply_text_transform;
pub use types::{
    AlignItemsStyle, BlendMode, BookmarkLevel, BookmarkState, BorderCollapse, BorderStyle,
    BoxDecorationBreak, BoxSizing, BreakInside, BreakValue, CaptionSide, ClearValue, ColumnFill,
    ColumnSpan, ComputedStyle, Direction, Display, FlexDirectionStyle, FlexWrapStyle, FloatValue,
    FontOpticalSizing, FootnoteDisplay, FootnotePolicy, HangingPunctuation, Hyphens,
    JustifyContentStyle, LineBreak, LineGrid, LineSnap, ListStylePosition, LogicalEdges,
    MarginTrim, MojigumiPreset, ObjectFit, Overflow, OverflowWrap, OverprintMode,
    ParagraphStartBracket, PhysicalEdges, PositionValue, PrintColorAdjust, ProcessingStep,
    PseudoStyles, RubyAlign, RubyMerge, RubyOverhang, RubyPosition, RunningFit, StyledTree,
    TableLayout, TextAlign, TextAlignLast, TextAutospace, TextCombineUpright, TextDecorationStyle,
    TextEmphasisPosition, TextOrientation, TextSpacingTrim, TextTransform, TextUnderlinePosition,
    TextWrap, UnicodeBidi, VerticalAlign, Visibility, WritingMode,
};

/// Minimal user-agent print stylesheet establishing HTML element defaults.
pub fn ua_print_stylesheet() -> Stylesheet {
    ua_print_stylesheet_cached().clone()
}

pub(crate) fn ua_print_stylesheet_cached() -> &'static Stylesheet {
    static UA_SHEET: std::sync::OnceLock<Stylesheet> = std::sync::OnceLock::new();
    UA_SHEET.get_or_init(|| {
        parse_stylesheet(
            "\
head, style, script, meta, link, title, rp, template, [hidden] { display: none; }
html, body, main, section, article, aside, nav, header, footer, div, p, blockquote, figure, figcaption, pre, hr, ul, ol, dl, dt, dd, details, summary, address { display: block; }
li { display: list-item; }
table { display: table; }
thead { display: table-header-group; }
tbody { display: table-row-group; }
tfoot { display: table-footer-group; }
tr { display: table-row; }
th, td { display: table-cell; }
caption { display: table-caption; }
ruby { display: ruby; }
rb { display: ruby-base; }
rt { display: ruby-text; font-size: 0.5em; }
h1 { display: block; font-size: 2em; font-weight: 700; margin: 0.67em 0; }
h2 { display: block; font-size: 1.5em; font-weight: 700; margin: 0.75em 0; }
h3 { display: block; font-size: 1.17em; font-weight: 700; margin: 0.83em 0; }
h4 { display: block; font-size: 1em; font-weight: 700; margin: 1em 0; }
h5 { display: block; font-size: 0.83em; font-weight: 700; margin: 1.17em 0; }
h6 { display: block; font-size: 0.67em; font-weight: 700; margin: 1.33em 0; }
p { margin-block: 0.8em; }
pre { white-space: pre; font-family: monospace; font-size: 8.5pt; }
code, kbd, samp { font-family: monospace; }
strong, b, th { font-weight: 700; }
em, i { font-style: italic; }
u, ins { text-decoration: underline; }
del, s { text-decoration: line-through; }
mark { background-color: #fff3a3; }
ins { background-color: #e6f6e6; }
del { color: #9a2c2c; }
sup, sub { font-size: 0.72em; }
small { font-size: 0.833em; }
q::before { content: open-quote; }
q::after { content: close-quote; }
",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{css::values::LengthPercentage, prepare_document};

    #[test]
    fn rem_resolves_against_document_root_font_size() {
        let html = r#"<!doctype html>
<html style="font-size: 10pt;">
<head><style>
@page { margin: 2rem; }
p { margin-top: 1.5rem; padding-left: 0.5rem; width: 20rem; }
</style></head>
<body><p id="target">Hello</p></body>
</html>"#;
        let doc = prepare_document(html, &[]);
        let master = doc.page_masters.resolve(None, 1, false, false);
        assert!((master.margin_pt.top - 20.0).abs() < 1e-3);

        let p_id = doc
            .dom
            .nodes
            .iter()
            .position(|n| matches!(&n.kind, crate::dom::NodeKind::Element(e) if e.id.as_deref() == Some("target")))
            .expect("target paragraph");
        let p_box = doc
            .box_tree
            .boxes
            .iter()
            .find(|b| b.dom_node == Some(crate::dom::NodeId(p_id)))
            .expect("target box");
        assert_eq!(p_box.style.margin.block_start, LengthPercentage::Pt(15.0));
        assert_eq!(p_box.style.padding.inline_start, LengthPercentage::Pt(5.0));
        assert_eq!(p_box.style.inline_size, LengthPercentage::Pt(200.0));
        assert!((p_box.style.root_font_size_pt() - 10.0).abs() < 1e-3);
    }

    #[test]
    fn typed_ext_styles_do_not_pollute_custom_properties_and_respect_inheritance() {
        let html = r#"<!doctype html>
<html>
<head><style>
.parent {
    text-transform: uppercase;
    opacity: 0.5;
    aspect-ratio: 16 / 9;
    quotes: "<<" ">>";
    -sorane-overprint: fill;
    -sorane-gyodori: 3;
}
</style></head>
<body><div class="parent"><span id="child">abc</span></div></body>
</html>"#;
        let doc = prepare_document(html, &[]);
        let child_id = doc
            .dom
            .nodes
            .iter()
            .position(|n| matches!(&n.kind, crate::dom::NodeKind::Element(e) if e.id.as_deref() == Some("child")))
            .expect("child span");
        let child_box = doc
            .box_tree
            .boxes
            .iter()
            .find(|b| b.dom_node == Some(crate::dom::NodeId(child_id)))
            .expect("child box");

        // Inherited extended properties flow to descendants without touching custom_properties.
        assert_eq!(child_box.style.text_transform(), TextTransform::Uppercase);
        assert_eq!(child_box.style.overprint(), OverprintMode::Fill);
        assert_eq!(
            child_box.style.quotes(),
            vec![("<<".to_owned(), ">>".to_owned())]
        );
        // Non-inherited local extended properties reset on descendants.
        assert!((child_box.style.opacity() - 1.0).abs() < 1e-6);
        assert_eq!(child_box.style.aspect_ratio(), None);
        assert_eq!(child_box.style.gyodori(), None);
        // No internal --sorane-* keys leak into custom_properties.
        assert!(child_box.style.custom_properties.is_empty());
    }
}
