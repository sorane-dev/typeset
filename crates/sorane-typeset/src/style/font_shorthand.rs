// SPDX-License-Identifier: MIT OR Apache-2.0

//! Expand the supported CSS `font` grammar before selecting the longhand winners.

use cssparser::{Parser, Token};

use super::properties::resolve_font_size_pt;
use crate::css::values::parse_length_percentage;

/// Keep quoted families, embedded slashes and math expressions intact.
fn component<'a>(p: &mut Parser<'a>) -> Option<&'a str> {
    p.skip_whitespace();
    let start = p.position();
    if matches!(p.next().ok()?, Token::Function(_)) {
        p.parse_nested_block(|args| {
            while args.next().is_ok() {}
            Ok::<_, cssparser::ParseError<()>>(())
        })
        .ok()?;
    }
    Some(p.slice_from(start))
}

fn family_list<'a>(p: &mut Parser<'a>) -> Option<&'a str> {
    p.skip_whitespace();
    let start = p.position();
    loop {
        match p.next().ok()? {
            Token::Ident(_) => while p.try_parse(|p| p.expect_ident_cloned()).is_ok() {},
            Token::QuotedString(_) => {}
            _ => return None,
        }
        if p.is_exhausted() {
            return Some(p.slice_from(start).trim());
        }
        p.expect_comma().ok()?;
    }
}

pub(super) fn expand(
    value: &str,
    parent_pt: f32,
    root_pt: f32,
) -> Option<[(&'static str, &str); 9]> {
    let mut p = Parser::new(value);
    let (mut style, mut variant, mut weight) = (None, None, None);
    let mut modifiers = 0;
    let size = loop {
        let part = component(&mut p)?;
        if resolve_font_size_pt(part, parent_pt, root_pt)
            .is_some_and(|pt| pt.is_finite() && pt > 0.0)
        {
            break part;
        }
        modifiers += 1;
        if modifiers > 4 {
            return None;
        }
        match part.to_ascii_lowercase().as_str() {
            "normal" => {}
            "italic" | "oblique" if style.is_none() => style = Some(part),
            "small-caps" if variant.is_none() => variant = Some(part),
            "bold" if weight.is_none() => weight = Some(part),
            _ if weight.is_none() && part.parse::<u16>().is_ok_and(|n| (1..=1000).contains(&n)) => {
                weight = Some(part)
            }
            _ => return None,
        }
    };
    let height = if p.try_parse(|p| p.expect_delim('/')).is_ok() {
        let h = component(&mut p)?;
        if !h.eq_ignore_ascii_case("normal")
            && !h.parse::<f32>().is_ok_and(|n| n.is_finite() && n > 0.0)
            && !parse_length_percentage(h)
                .and_then(|v| v.to_pt(parent_pt, root_pt, Some(parent_pt)))
                .is_some_and(|v| v.is_finite() && v > 0.0)
        {
            return None;
        }
        h
    } else {
        "normal"
    };
    let family = family_list(&mut p)?;
    Some([
        ("font-size", size),
        ("line-height", height),
        ("font-family", family),
        ("font-style", style.unwrap_or("normal")),
        ("font-weight", weight.unwrap_or("normal")),
        ("font-variant", variant.unwrap_or("normal")),
        ("font-feature-settings", "normal"),
        ("font-variation-settings", "normal"),
        ("font-optical-sizing", "auto"),
    ])
}

#[cfg(test)]
mod tests {
    use crate::{prepare_document, style::ComputedStyle};

    fn computed(declarations: &str) -> ComputedStyle {
        let html = format!("<style>p {{ {declarations} }}</style><p>例</p>");
        prepare_document(&html, &[])
            .box_tree
            .boxes
            .into_iter()
            .find(|b| b.tag.as_deref() == Some("p"))
            .unwrap()
            .style
    }

    #[test]
    fn shorthand_matches_longhands_and_keeps_family_tokens() {
        let long = computed(r#"font-size:10pt; line-height:1.6; font-family:"IPAGothic";"#);
        let short = computed(r#"font:10pt/1.6 "IPAGothic";"#);
        assert_eq!(short.font_size_pt, 10.);
        assert_eq!(short.font_size_pt, long.font_size_pt);
        assert_eq!(short.line_height, long.line_height);
        assert_eq!(short.font_family, long.font_family);
        let s =
            computed(r#"font: italic 600 small-caps 1.5em / 120% "A/B Sans", Noto Serif, serif;"#);
        assert_eq!(
            s.font_family.as_deref(),
            Some(r#""A/B Sans", Noto Serif, serif"#)
        );
        assert_eq!(s.font_weight, 600);
        assert_eq!(s.font_style, "italic");
        assert_eq!(s.line_height.as_deref(), Some("120%"));
        assert!(!s.font_variant_features.is_empty());
    }

    #[test]
    fn shorthand_participates_in_cascade_and_resets_omitted_values() {
        let s = computed(
            "font-weight:700; font-size:21pt; font-style:italic; line-height:2; font:var(--body); --body: 10pt serif; font-weight:500; margin-top:2em",
        );
        assert_eq!(s.font_size_pt, 10.);
        assert_eq!(s.font_weight, 500);
        assert_eq!(s.font_style, "normal");
        assert_eq!(s.line_height.as_deref(), Some("normal"));
        assert_eq!(s.font_family.as_deref(), Some("serif"));
        let s = computed(
            "font-size:17pt !important; font:bold 11pt/14pt serif; font-family:sans-serif",
        );
        assert_eq!(s.font_size_pt, 17.);
        assert_eq!(s.font_weight, 700);
        assert_eq!(s.font_family.as_deref(), Some("sans-serif"));
        let s = computed("font:italic 9pt sans-serif !important; font-style:normal");
        assert_eq!(s.font_style, "italic");
    }

    #[test]
    fn invalid_shorthands_are_ignored_as_a_whole() {
        for bad in [
            "italic 13pt",
            "bold 12pt/ serif",
            "13pt/invalid serif",
            "10pt serif,",
            "italic italic 9pt serif",
            "unknown 14pt serif",
            "12pt / -1 serif",
        ] {
            let s = computed(&format!("font:bold 8pt monospace; font:{bad}"));
            assert_eq!(s.font_size_pt, 8., "{bad}");
            assert_eq!(s.font_weight, 700, "{bad}");
            assert_eq!(s.font_family.as_deref(), Some("monospace"), "{bad}");
        }

        let s = computed(
            "font:8pt serif !important; font:italic 13pt !important; font:12pt sans-serif",
        );
        assert_eq!(s.font_size_pt, 8.);
        assert_eq!(s.font_family.as_deref(), Some("serif"));
        let s = computed("font:8pt serif; font:11pt monospace; font:italic 13pt");
        assert_eq!(s.font_size_pt, 11.);
        assert_eq!(s.font_family.as_deref(), Some("monospace"));
    }
}
