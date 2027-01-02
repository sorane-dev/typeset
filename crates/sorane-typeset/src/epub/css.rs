// SPDX-License-Identifier: MIT OR Apache-2.0

//! EPUB 3.3 CSS sanitization and built-in stylesheets for both general technical books
//! (horizontal LTR) and Japanese vertical writing (`vertical-rl` / `vertical-lr`).

use super::EpubWritingMode;

/// Base stylesheet tailored for reflowable technical books and general horizontal publications.
///
/// Designed for cross-reader compatibility (Apple Books, Kindle, Kobo, Thorium / Readium):
/// - Preserves reader font/size overrides by avoiding hardcoded root font sizes or fixed page boxes.
/// - Wraps long code lines (`pre-wrap` + `overflow-wrap: anywhere`) so code never clips off-screen.
/// - Styles tables, figures, blockquotes, admonitions, math, ruby, and footnotes cleanly.
pub(crate) const EPUB_HORIZONTAL_BASE_CSS: &str = r#"@charset "UTF-8";

html {
  line-height: 1.65;
  overflow-wrap: break-word;
  -webkit-hyphens: auto;
  hyphens: auto;
}

body {
  margin: 0;
  padding: 0;
}

h1, h2, h3, h4, h5, h6 {
  line-height: 1.3;
  font-weight: 700;
  margin-top: 1.5em;
  margin-bottom: 0.6em;
  break-after: avoid;
  page-break-after: avoid;
  -webkit-hyphens: none;
  hyphens: none;
}

h1 { font-size: 1.6em; }
h2 { font-size: 1.32em; border-bottom: 1px solid #d0d7de; padding-bottom: 0.2em; }
h3 { font-size: 1.15em; }

p {
  margin: 0 0 0.85em 0;
}

a {
  color: #0969da;
  text-decoration: underline;
}

code, kbd, samp {
  font-family: ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace;
  font-size: 0.9em;
}

:not(pre) > code {
  background-color: #f4f6f8;
  border-radius: 3px;
  padding: 0.1em 0.3em;
}

pre {
  background-color: #f6f8fa;
  border: 1px solid #d8dee4;
  border-radius: 4px;
  padding: 0.75em 0.9em;
  margin: 1em 0;
  overflow-x: auto;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  line-height: 1.45;
  break-inside: avoid;
  page-break-inside: avoid;
}

pre code {
  background: transparent;
  padding: 0;
  font-size: 0.85em;
}

blockquote {
  margin: 1em 0;
  padding: 0.4em 1em;
  border-left: 3px solid #6e7781;
  color: #424a53;
}

table {
  border-collapse: collapse;
  width: 100%;
  max-width: 100%;
  margin: 1em 0;
  font-size: 0.92em;
}

th, td {
  border: 1px solid #d0d7de;
  padding: 0.4em 0.6em;
  text-align: left;
  vertical-align: top;
  overflow-wrap: break-word;
}

thead th {
  background-color: #f4f6f8;
  font-weight: 700;
}

figure {
  margin: 1.2em 0;
  text-align: center;
  break-inside: avoid;
  page-break-inside: avoid;
}

figcaption {
  font-size: 0.88em;
  color: #57606a;
  margin-top: 0.4em;
}

img, svg {
  max-width: 100%;
  height: auto;
}

hr {
  border: 0;
  border-top: 1px solid #d0d7de;
  margin: 1.5em 0;
}

ul, ol {
  margin: 0.5em 0 1em 0;
  padding-left: 1.6em;
}

li {
  margin: 0.25em 0;
}

dl { margin: 0.8em 0; }
dt { font-weight: 700; margin-top: 0.6em; }
dd { margin: 0.2em 0 0.5em 1.4em; }

ruby rt {
  font-size: 0.55em;
}

ruby rtc {
  font-size: 0.55em;
}

.sorane-nobr {
  white-space: nowrap;
}

.sorane-horizontal {
  writing-mode: horizontal-tb;
  -epub-writing-mode: horizontal-tb;
  -webkit-writing-mode: horizontal-tb;
}

.sorane-smallcaps {
  font-variant-caps: small-caps;
}

.sorane-dropcap {
  float: left;
  font-size: 2.6em;
  line-height: 0.9;
  padding-inline-end: 0.12em;
}

.sorane-equation {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1em;
  margin-block: 0.8em;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-equation-body {
  flex: 1 1 auto;
  text-align: center;
}

.sorane-equation-number {
  flex: 0 0 auto;
}

.sorane-theorem {
  margin-block: 0.9em;
  padding: 0.65em 0.9em;
  border-inline-start: 3px solid #7c3aed;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-theorem-header {
  font-weight: bold;
  margin-block-end: 0.35em;
}

.sorane-theorem-badge {
  font-weight: bold;
  margin-inline-end: 0.4em;
}

.sorane-proof {
  margin-block: 0.75em;
  padding-inline-start: 0.8em;
  border-inline-start: 2px solid #999;
}

.sorane-proof-header {
  font-style: italic;
  font-weight: bold;
}

.sorane-qed {
  float: right;
}

.sorane-epigraph {
  margin-block: 1em;
  margin-inline-start: auto;
  max-inline-size: 70%;
  text-align: end;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-epigraph blockquote {
  margin: 0;
  padding: 0;
  border: 0;
  font-style: italic;
}

.sorane-epigraph figcaption {
  margin-block-start: 0.3em;
  font-size: 0.9em;
}

table > caption {
  caption-side: top;
  text-align: start;
  font-weight: bold;
  margin-block-end: 0.35em;
}

.footnotes, section[epub|type~="footnotes"] {
  margin-top: 2em;
  padding-top: 0.8em;
  border-top: 1px solid #d0d7de;
  font-size: 0.88em;
}

a.footnote-ref, a[epub|type~="noteref"] {
  text-decoration: none;
  font-size: 0.8em;
  vertical-align: super;
}

nav#toc ol {
  list-style-type: none;
  padding-left: 0;
}

nav#toc ol ol {
  padding-left: 1.2em;
}

.sorane-cover {
  margin: 0;
  padding: 0;
  text-align: center;
}

/* Canonical soraneMark v2 callout containers */
aside.callout, details.callout {
  margin: 1em 0;
  padding: 0.65em 0.9em;
  border-inline-start: 4px solid #2563eb;
  background-color: #f2f6fd;
  break-inside: avoid;
  page-break-inside: avoid;
}

.callout-title, .callout > summary {
  font-weight: 700;
  margin-block-end: 0.35em;
}

.callout-note {
  border-inline-start-color: #2563eb;
  background-color: #f2f6fd;
}

.callout-tip {
  border-inline-start-color: #16a34a;
  background-color: #f0fdf4;
}

.callout-important {
  border-inline-start-color: #7c3aed;
  background-color: #f5f3ff;
}

.callout-warning {
  border-inline-start-color: #d97706;
  background-color: #fffbeb;
}

.callout-caution {
  border-inline-start-color: #dc2626;
  background-color: #fef2f2;
}

/* CJK inline helpers in horizontal EPUB */
.sorane-emphasis {
  -webkit-text-emphasis: filled dot;
  text-emphasis: filled dot;
}

.sorane-tcy {
  text-combine-upright: all;
}

.sorane-warichu {
  font-size: 0.72em;
}

/* Sidenotes, bibliographies, and endnotes */
.sorane-sidenote {
  font-size: 0.88em;
  color: #475569;
  background-color: #f4f6f8;
  border-inline-start: 2px solid #94a3b8;
  padding: 0.15em 0.5em;
  margin-inline: 0.35em;
}

aside.sorane-sidenote {
  display: block;
  margin: 0.8em 0;
  padding: 0.5em 0.75em;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-bibliography, .sorane-endnotes {
  margin-block-start: 1.8em;
  padding-block-start: 0.8em;
  border-block-start: 1px solid #d0d7de;
  font-size: 0.9em;
}
"#;

/// Base stylesheet tailored for Japanese vertical writing (`vertical-rl`) EPUB 3.3 books,
/// incorporating EBPAJ / Densho-kyo conventions and `-epub-*` / `-webkit-*` prefixes for
/// Apple Books, Kindle, Kobo, and Thorium / Readium.
pub(crate) const EPUB_VERTICAL_RL_BASE_CSS: &str = r#"@charset "UTF-8";

html, html.vrtl {
  writing-mode: vertical-rl;
  -epub-writing-mode: vertical-rl;
  -webkit-writing-mode: vertical-rl;
  line-break: strict;
  -epub-line-break: strict;
  -webkit-line-break: strict;
  word-break: normal;
  -epub-word-break: normal;
  line-height: 1.75;
  text-align: justify;
  overflow-wrap: break-word;
}

body {
  margin: 0;
  padding: 0;
}

h1, h2, h3, h4, h5, h6 {
  font-weight: 700;
  line-height: 1.4;
  margin-block-start: 1.5em;
  margin-block-end: 0.8em;
  text-indent: 0;
  break-after: avoid;
  page-break-after: avoid;
}

h1 { font-size: 1.45em; }
h2 { font-size: 1.25em; }
h3 { font-size: 1.1em; }

p {
  margin: 0;
  text-indent: 1em;
}

h1 + p, h2 + p, h3 + p,
blockquote p, figcaption p, li p, td p, th p, .no-indent {
  text-indent: 0;
}

/* Tate-chu-yoko (縦中横): 2-digit numbers or short Latin tokens upright in vertical lines */
.tcy, .tate-chu-yoko, .sorane-tcy, span.tcy {
  text-combine-upright: all;
  -epub-text-combine: horizontal;
  -webkit-text-combine: horizontal;
  text-indent: 0;
}

/* Upright vs sideways Latin orientation helpers */
.upright {
  text-orientation: upright;
  -epub-text-orientation: upright;
  -webkit-text-orientation: upright;
}

.sideways {
  text-orientation: sideways;
  -epub-text-orientation: sideways;
  -webkit-text-orientation: sideways;
}

/* Bouten / Kenten (傍点・圏点) */
.bouten, .kenten, .emphasis-dot, .sorane-emphasis, em.sesame {
  font-style: normal;
  text-emphasis-style: filled sesame;
  -epub-text-emphasis-style: filled sesame;
  -webkit-text-emphasis-style: filled sesame;
  text-emphasis-position: over right;
  -webkit-text-emphasis-position: over right;
}

.bousen, .sideline {
  text-decoration: overline;
}

/* Warichu (割注) and Kanbun Kundoku (漢文訓点) reflowable fallbacks */
.sorane-warichu, .warichu {
  font-size: 0.72em;
}

.sorane-kaeriten, .kaeriten,
.sorane-okurigana, .okurigana,
.sorane-tateten, .tateten {
  font-size: 0.55em;
}

ruby {
  ruby-align: space-around;
}

ruby rt {
  font-size: 0.5em;
}

ruby rtc {
  font-size: 0.5em;
}

.sorane-nobr {
  white-space: nowrap;
}

.sorane-horizontal {
  writing-mode: horizontal-tb;
  -epub-writing-mode: horizontal-tb;
  -webkit-writing-mode: horizontal-tb;
}

.sorane-smallcaps {
  font-variant-caps: small-caps;
}

.sorane-dropcap {
  float: left;
  font-size: 2.6em;
  line-height: 0.9;
  padding-inline-end: 0.12em;
}

.sorane-equation {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 1em;
  margin-block: 0.8em;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-equation-body {
  flex: 1 1 auto;
  text-align: center;
}

.sorane-equation-number {
  flex: 0 0 auto;
}

.sorane-theorem {
  margin-block: 0.9em;
  padding: 0.65em 0.9em;
  border-inline-start: 3px solid #7c3aed;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-theorem-header {
  font-weight: bold;
  margin-block-end: 0.35em;
}

.sorane-theorem-badge {
  font-weight: bold;
  margin-inline-end: 0.4em;
}

.sorane-proof {
  margin-block: 0.75em;
  padding-inline-start: 0.8em;
  border-inline-start: 2px solid #999;
}

.sorane-proof-header {
  font-style: italic;
  font-weight: bold;
}

.sorane-qed {
  float: right;
}

.sorane-epigraph {
  margin-block: 1em;
  margin-inline-start: auto;
  max-inline-size: 70%;
  text-align: end;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-epigraph blockquote {
  margin: 0;
  padding: 0;
  border: 0;
  font-style: italic;
}

.sorane-epigraph figcaption {
  margin-block-start: 0.3em;
  font-size: 0.9em;
}

table > caption {
  caption-side: top;
  text-align: start;
  font-weight: bold;
  margin-block-end: 0.35em;
}

blockquote {
  margin-block: 1em;
  margin-inline: 1.5em 0.5em;
  padding-block: 0.4em;
  border-block-start: 2px solid #888;
}

/* Technical content inside vertical books: keep code blocks readable in horizontal-tb */
pre, .horizontal-island {
  writing-mode: horizontal-tb;
  -epub-writing-mode: horizontal-tb;
  -webkit-writing-mode: horizontal-tb;
  text-align: left;
  text-indent: 0;
  margin-block: 1em;
}

pre {
  background-color: #f6f8fa;
  border: 1px solid #d8dee4;
  border-radius: 4px;
  padding: 0.7em 0.85em;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  line-height: 1.45;
  break-inside: avoid;
  page-break-inside: avoid;
}

code, kbd, samp {
  font-family: ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace;
  font-size: 0.9em;
}

table {
  border-collapse: collapse;
  margin-block: 1em;
  font-size: 0.92em;
}

th, td {
  border: 1px solid #bbb;
  padding: 0.35em 0.5em;
  vertical-align: top;
}

figure {
  margin-block: 1em;
  text-align: center;
  break-inside: avoid;
  page-break-inside: avoid;
}

figcaption {
  font-size: 0.88em;
  margin-block-start: 0.4em;
  text-indent: 0;
}

img, svg {
  max-width: 100%;
  max-height: 100%;
  height: auto;
}

ul, ol {
  margin-block: 0.6em;
  padding-inline-start: 1.5em;
}

.footnotes, section[epub|type~="footnotes"] {
  margin-block-start: 1.8em;
  padding-block-start: 0.8em;
  border-block-start: 1px solid #ccc;
  font-size: 0.88em;
}

a.footnote-ref, a[epub|type~="noteref"] {
  text-decoration: none;
  font-size: 0.75em;
}

nav#toc ol {
  list-style-type: none;
  padding-inline-start: 0;
}

nav#toc ol ol {
  padding-inline-start: 1.2em;
}

.sorane-cover {
  writing-mode: horizontal-tb;
  -epub-writing-mode: horizontal-tb;
  -webkit-writing-mode: horizontal-tb;
  margin: 0;
  padding: 0;
  text-align: center;
}

/* Canonical soraneMark v2 callout containers */
aside.callout, details.callout {
  margin-block: 1em;
  padding: 0.65em 0.9em;
  border-inline-start: 4px solid #2563eb;
  background-color: #f2f6fd;
  break-inside: avoid;
  page-break-inside: avoid;
}

.callout-title, .callout > summary {
  font-weight: 700;
  margin-block-end: 0.35em;
  text-indent: 0;
}

.callout-note {
  border-inline-start-color: #2563eb;
  background-color: #f2f6fd;
}

.callout-tip {
  border-inline-start-color: #16a34a;
  background-color: #f0fdf4;
}

.callout-important {
  border-inline-start-color: #7c3aed;
  background-color: #f5f3ff;
}

.callout-warning {
  border-inline-start-color: #d97706;
  background-color: #fffbeb;
}

.callout-caution {
  border-inline-start-color: #dc2626;
  background-color: #fef2f2;
}

/* Sidenotes, bibliographies, and endnotes */
.sorane-sidenote {
  font-size: 0.88em;
  color: #475569;
  background-color: #f4f6f8;
  border-inline-start: 2px solid #94a3b8;
  padding: 0.15em 0.5em;
  margin-inline: 0.35em;
}

aside.sorane-sidenote {
  display: block;
  margin-block: 0.8em;
  padding: 0.5em 0.75em;
  break-inside: avoid;
  page-break-inside: avoid;
}

.sorane-bibliography, .sorane-endnotes {
  margin-block-start: 1.8em;
  padding-block-start: 0.8em;
  border-block-start: 1px solid #ccc;
  font-size: 0.9em;
}
"#;

/// Base stylesheet for `vertical-lr` vertical writing EPUB 3.3 books.
pub(crate) fn base_css_for_mode(mode: EpubWritingMode) -> String {
    match mode {
        EpubWritingMode::VerticalRl => EPUB_VERTICAL_RL_BASE_CSS.to_owned(),
        EpubWritingMode::VerticalLr => EPUB_VERTICAL_RL_BASE_CSS
            .replace("vertical-rl", "vertical-lr")
            .replace("html.vrtl", "html.vltr"),
        EpubWritingMode::HorizontalRtl => {
            format!("{EPUB_HORIZONTAL_BASE_CSS}\nhtml, html.hrtl {{ direction: rtl; }}\n")
        }
        EpubWritingMode::Auto | EpubWritingMode::HorizontalLtr => {
            EPUB_HORIZONTAL_BASE_CSS.to_owned()
        }
    }
}

/// Sanitize print-targeted CSS for EPUB 3.3 conformance by stripping `@page` rules and
/// `@media print` blocks while preserving content, typography, syntax-highlight, vertical,
/// and `@font-face` rules.
pub(crate) fn sanitize_css_for_epub(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;

    while i < bytes.len() {
        // Copy CSS comments verbatim so `@page` inside comments is untouched.
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            } else {
                i = bytes.len();
            }
            out.push_str(&css[start..i]);
            continue;
        }

        // Copy quoted strings verbatim.
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = skip_css_string(bytes, i);
            out.push_str(&css[i..end]);
            i = end;
            continue;
        }

        // Detect `@page`, `@import`, `@charset`, and `@media print` at-rules.
        if bytes[i] == b'@' {
            let rest = &css[i..];
            if starts_with_at_keyword(rest, "@page") {
                i = skip_at_rule_block(bytes, i);
                continue;
            }
            if starts_with_at_keyword(rest, "@import") {
                i = skip_at_rule_semicolon(bytes, i);
                continue;
            }
            if starts_with_at_keyword(rest, "@media")
                && let Some(block_start) = find_at_rule_brace(bytes, i)
            {
                let prelude = css[i + "@media".len()..block_start].trim();
                if is_print_only_media_query(prelude) {
                    i = skip_balanced_braces(bytes, block_start);
                    continue;
                }
            }
            // Also strip `@charset` from merged user fragments because the combined stylesheet
            // emits a single leading `@charset "UTF-8";`.
            if starts_with_at_keyword(rest, "@charset") {
                i = skip_at_rule_semicolon(bytes, i);
                continue;
            }
        }

        // Neutralize remote or active `url(...)` references inside EPUB CSS.
        if bytes[i..]
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"url("))
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'-'
                    || bytes[i - 1] == b'_'))
        {
            let close_end = skip_balanced_parens(bytes, i + 3);
            let inner = css[i + 4..close_end.saturating_sub(1)].trim();
            if is_safe_epub_css_url(inner) {
                out.push_str(&css[i..close_end]);
            } else {
                out.push_str("none");
            }
            i = close_end;
            continue;
        }

        // Advance one UTF-8 character safely.
        let Some(ch) = css[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    strip_shadow_host_selectors(out.trim())
}

/// Remove Shadow DOM `:host` / `:host(...)` selectors (e.g. from web-component stylesheets
/// such as `sorane-mark`'s standalone highlight CSS) which EPUBCheck rejects with `CSS-008`.
fn strip_shadow_host_selectors(css: &str) -> String {
    if !css.to_ascii_lowercase().contains(":host") {
        return css.to_owned();
    }
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&css[start..i]);
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = skip_css_string(bytes, i);
            out.push_str(&css[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b':'
            && bytes[i..]
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case(b":host"))
        {
            let next = bytes.get(i + 5).copied();
            let end = if next == Some(b'(') {
                Some(skip_balanced_parens(bytes, i + 5))
            } else if next.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'-' && b != b'_') {
                Some(i + 5)
            } else {
                None
            };
            if let Some(host_end) = end {
                // Case 1: preceded by a comma in a selector list -> drop `, ... :host(...)`.
                let trimmed_len = out.trim_end().len();
                if trimmed_len > 0 && out.as_bytes()[trimmed_len - 1] == b',' {
                    out.truncate(trimmed_len - 1);
                    i = host_end;
                    continue;
                }
                // Case 2: followed by a comma in a selector list -> drop `:host(...) ,`.
                let mut after = host_end;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if after < bytes.len() && bytes[after] == b',' {
                    after += 1;
                    while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                        after += 1;
                    }
                    i = after;
                    continue;
                }
                // Case 3: standalone selector -> fall back to `:root`.
                out.push_str(":root");
                i = host_end;
                continue;
            }
        }
        let Some(ch) = css[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_owned()
}

fn skip_balanced_parens(bytes: &[u8], open_idx: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_css_string(bytes, i),
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Detect whether the document's root (`<html>` or `<body>`) resolves to vertical writing mode
/// under the real CSS cascade, avoiding false positives from unused utility selectors.
pub(crate) fn detect_writing_mode_from_css(
    dom: &crate::dom::Dom,
    css: &str,
) -> Option<EpubWritingMode> {
    if css.trim().is_empty() {
        return None;
    }
    let sheet = crate::css::parse_stylesheet(css);
    let styled = crate::style::compute_styles(dom, &sheet);
    for node_id in [dom.body_element(), dom.document_element()]
        .into_iter()
        .flatten()
    {
        match styled.style(node_id).writing_mode {
            crate::style::WritingMode::VerticalRl => return Some(EpubWritingMode::VerticalRl),
            crate::style::WritingMode::VerticalLr => return Some(EpubWritingMode::VerticalLr),
            crate::style::WritingMode::HorizontalTb => {}
        }
    }
    None
}

fn starts_with_at_keyword(s: &str, kw: &str) -> bool {
    if !s
        .as_bytes()
        .get(..kw.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(kw.as_bytes()))
    {
        return false;
    }
    match s.as_bytes().get(kw.len()) {
        None => true,
        Some(b) => !b.is_ascii_alphanumeric() && *b != b'-' && *b != b'_',
    }
}

fn is_safe_epub_css_url(raw_inner: &str) -> bool {
    let trimmed = raw_inner.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    let compact: String = unquoted
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    if compact.is_empty() || compact.starts_with("//") {
        return false;
    }
    let lower = compact.to_ascii_lowercase();
    if lower.starts_with("data:") {
        return lower.starts_with("data:image/png;base64,")
            || lower.starts_with("data:image/jpeg;base64,")
            || lower.starts_with("data:image/jpg;base64,")
            || lower.starts_with("data:image/gif;base64,")
            || lower.starts_with("data:image/webp;base64,");
    }
    // Reject external/active schemes (http:, https:, javascript:, vbscript:, file:, etc.);
    // allow only fragment (`#id`) or relative in-container package references.
    if lower.starts_with('#') {
        return true;
    }
    !matches!(lower.find([':', '/', '?', '#']), Some(idx) if lower.as_bytes()[idx] == b':')
}

/// Sanitize an inline `style="..."` attribute for EPUB 3.3 output, neutralizing legacy script
/// constructs and unsafe/remote `url(...)` references.
#[allow(dead_code)]
pub(crate) fn sanitize_inline_style_for_epub(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = skip_css_string(bytes, i);
            out.push_str(&raw[i..end]);
            i = end;
            continue;
        }
        if bytes[i..]
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"url("))
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'-'
                    || bytes[i - 1] == b'_'))
        {
            let close_end = skip_balanced_parens(bytes, i + 3);
            let inner = raw[i + 4..close_end.saturating_sub(1)].trim();
            if is_safe_epub_css_url(inner) {
                out.push_str(&raw[i..close_end]);
            } else {
                out.push_str("none");
            }
            i = close_end;
            continue;
        }
        if bytes[i..]
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"expression("))
        {
            i = skip_balanced_parens(bytes, i + 10);
            out.push_str("none");
            continue;
        }
        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    let lowered = out.to_ascii_lowercase();
    if lowered.contains("-moz-binding") || lowered.contains("behavior:") {
        let kept: Vec<&str> = out
            .split(';')
            .filter(|decl| {
                let d = decl.trim().to_ascii_lowercase();
                !d.starts_with("-moz-binding") && !d.starts_with("behavior")
            })
            .collect();
        return kept.join(";").trim().to_owned();
    }
    out.trim().to_owned()
}

fn is_print_only_media_query(prelude: &str) -> bool {
    let norm = prelude
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    norm == "print" || norm == "only print" || norm.starts_with("print and ")
}

fn skip_css_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn find_at_rule_brace(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_css_string(bytes, i),
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'{' => return Some(i),
            b';' => return None,
            _ => i += 1,
        }
    }
    None
}

fn skip_balanced_braces(bytes: &[u8], brace_start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = brace_start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_css_string(bytes, i),
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_at_rule_block(bytes: &[u8], start: usize) -> usize {
    if let Some(brace) = find_at_rule_brace(bytes, start) {
        skip_balanced_braces(bytes, brace)
    } else {
        skip_at_rule_semicolon(bytes, start)
    }
}

fn skip_at_rule_semicolon(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => i = skip_css_string(bytes, i),
            b';' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_css_strips_nested_page_and_print_media_rules() {
        let input = r#"
@charset "UTF-8";
@page {
  size: A5;
  margin: 18mm;
  @top-center { content: string(chapter); }
}
@page :first { margin-top: 25mm; }
@media print {
  .no-print { display: none; }
}
body { color: #222; }
pre { background: #f6f8fa; }
"#;
        let out = sanitize_css_for_epub(input);
        assert!(!out.contains("@page"), "got: {out}");
        assert!(!out.contains("@media print"), "got: {out}");
        assert!(!out.contains("@charset"), "got: {out}");
        assert!(out.contains("body { color: #222; }"), "got: {out}");
        assert!(out.contains("pre { background: #f6f8fa; }"), "got: {out}");
    }

    #[test]
    fn detects_vertical_writing_mode_in_css() {
        let dom = crate::dom::parse_html("<!doctype html><html><body><p>hi</p></body></html>");
        assert_eq!(
            detect_writing_mode_from_css(&dom, "html { writing-mode: vertical-rl; }"),
            Some(EpubWritingMode::VerticalRl)
        );
        assert_eq!(
            detect_writing_mode_from_css(&dom, "body { writing-mode: vertical-lr; }"),
            Some(EpubWritingMode::VerticalLr)
        );
        assert_eq!(
            detect_writing_mode_from_css(&dom, ".unused-vertical { writing-mode: vertical-rl; }"),
            None
        );
        assert_eq!(
            detect_writing_mode_from_css(&dom, "body { color: black; }"),
            None
        );
    }

    #[test]
    fn sanitize_css_strips_shadow_dom_host_selectors() {
        let input = r#"
:host,
:root { --accent: #0969da; }
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]),
  :host(:not([data-theme="light"])) { --accent: #58a6ff; }
}
"#;
        let out = sanitize_css_for_epub(input);
        assert!(!out.contains(":host"), "got: {out}");
        assert!(out.contains(":root { --accent: #0969da; }"), "got: {out}");
        assert!(
            out.contains(":root:not([data-theme=\"light\"]) { --accent: #58a6ff; }"),
            "got: {out}"
        );
    }
}
