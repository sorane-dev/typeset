// SPDX-License-Identifier: MIT OR Apache-2.0

use std::{fs, path::Path};

use serde::Serialize;
use sorane_typeset::{
    diff::{DocumentDiffReport, TextRevision, diff_text_across_pages},
    layout::{FragmentTree, LayoutDiagnostic, OutlineEntry},
};

use super::CliConfig;

#[derive(Serialize)]
struct Review<'a> {
    title: Option<&'a str>,
    lang: Option<&'a str>,
    proof: Option<&'a str>,
    revised: Option<&'a str>,
    old_outline: &'a [OutlineEntry],
    new_outline: &'a [OutlineEntry],
    diagnostics: &'a [LayoutDiagnostic],
    revisions: Vec<TextRevision>,
    report: &'a DocumentDiffReport,
}

// Link only explicitly requested sibling PDFs. Never export a local directory.
fn sibling<'a>(path: &Path, pdf: &'a Path) -> Option<&'a str> {
    fn directory(file: &Path) -> Option<std::path::PathBuf> {
        let parent = file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::canonicalize(parent).ok()
    }
    if directory(path)? != directory(pdf)? || !pdf.extension()?.eq_ignore_ascii_case("pdf") {
        return None;
    }
    pdf.file_name()?.to_str()
}

pub(super) fn write_review(
    path: &Path,
    cfg: &CliConfig,
    old: &FragmentTree,
    new: &FragmentTree,
    report: &DocumentDiffReport,
) -> Result<(), String> {
    let data = Review {
        title: cfg
            .pdf
            .title
            .as_deref()
            .or_else(|| new.outlines.first().map(|h| h.title.as_str())),
        lang: cfg.pdf.lang.as_deref(),
        proof: cfg.diff_pdf.as_deref().and_then(|p| sibling(path, p)),
        revised: sibling(path, Path::new(&cfg.out)),
        old_outline: &old.outlines,
        new_outline: &new.outlines,
        diagnostics: &new.diagnostics,
        revisions: diff_text_across_pages(old, new),
        report,
    };
    // The HTML data block is raw text. User text cannot close its script tag.
    let json = serde_json::to_string(&data)
        .map_err(|e| format!("failed to serialize review: {e}"))?
        .replace('<', "\\u003c");
    let html = include_str!("review.html").replacen("__REVIEW_DATA__", &json, 1);
    fs::write(path, html)
        .map_err(|e| format!("failed to write HTML review to {}: {e}", path.display()))
}
