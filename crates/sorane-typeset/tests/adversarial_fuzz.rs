// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deterministic adversarial fuzz-regression tests for `sorane-typeset`.

use sorane_typeset::{
    epub::{EpubOptions, render_html_to_epub},
    prepare_document,
};

#[test]
fn typeset_survives_deeply_nested_html_and_malformed_css() {
    let mut deep_html = String::new();
    for _ in 0..200 {
        deep_html.push_str("<div>");
    }
    deep_html.push_str("<span>deep</span>");
    for _ in 0..200 {
        deep_html.push_str("</div>");
    }

    let adversarial_css = [
        "/* unclosed comment",
        ":host(:is(a, b, (((((((",
        "body { background: url(\"javascript:alert(1)\"); behavior: url(x); width: calc(1px + calc(2px + 3px)); }",
        "@page :first { margin: ; @top-left { content: \"unclosed",
        "div { content: expression(alert(1)); -moz-binding: url(x); }",
        "",
    ];

    let epub_opts = EpubOptions::default();
    for css in adversarial_css {
        let _ = prepare_document(&deep_html, &[css]);
        let _ = render_html_to_epub(&deep_html, &[css], &epub_opts);
    }

    let weird_html_samples = [
        "",
        "<table><tr><th rowspan=\"999\" colspan=\"999\">a</th></tr></table>",
        "<p style=\"writing-mode: vertical-rl\"><span class=\"warichu\"></span></p>",
        "<template><script>bad</script></template><p>\u{0}\u{fffe}text</p>",
        "<style>@import url('http://evil.example/a.css');</style><p>hi</p>",
        "<svg><foreignObject><iframe src='javascript:1'></iframe></foreignObject></svg>",
    ];
    for html in weird_html_samples {
        let _ = prepare_document(html, &adversarial_css);
        let _ = render_html_to_epub(html, &adversarial_css, &epub_opts);
    }
}
