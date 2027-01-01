// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::BTreeMap;

use serde::Serialize;

use super::{FragmentTree, RectPt, extract_page_atoms};

/// A laid-out body line, with a physical location in its own edition.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisionLine {
    /// Physical page, starting at one.
    pub page: usize,
    /// Trim-page coordinates in points.
    pub rect: RectPt,
    /// Visible text in reading order.
    pub text: String,
}

/// A run of unmatched body lines between two stable textual anchors.
/// An empty old or new side represents an insertion or deletion respectively.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextRevision {
    /// Lines in the earlier edition.
    pub old: Vec<RevisionLine>,
    /// Lines in the revised edition.
    pub new: Vec<RevisionLine>,
    /// Adjacent location for an insertion in the earlier edition.
    pub old_context: Option<RevisionLine>,
    /// Adjacent location for a deletion in the revised edition.
    pub new_context: Option<RevisionLine>,
}

/// Find body text to review even when an edit shifts the rest of a book by several pages.
///
/// Equal lines can match across page boundaries. Wrapping, generated page references and
/// reordered lines can still produce candidates. This does not check graphics, artifacts,
/// links, style or position. Use [`super::diff_fragment_trees`] for the page-level comparison.
pub fn diff_text_across_pages(old: &FragmentTree, new: &FragmentTree) -> Vec<TextRevision> {
    fn lines(tree: &FragmentTree) -> Vec<RevisionLine> {
        let mut result = Vec::new();
        for (index, page) in tree.pages.iter().enumerate() {
            for atom in extract_page_atoms(page, tree.reading_progression.is_vertical()) {
                // Media atoms have no text paints. A literal "[Image]" remains text.
                if !atom.paints.is_empty() {
                    result.push(RevisionLine {
                        page: index + 1,
                        rect: atom.rect,
                        text: atom.display,
                    });
                }
            }
        }
        result
    }
    revisions(&lines(old), &lines(new))
}

// Patience diff anchors. Only unique lines can anchor a match. Selecting the longest
// increasing subsequence preserves order without a quadratic whole-book LCS matrix.
fn anchors(old: &[RevisionLine], new: &[RevisionLine]) -> Vec<(usize, usize)> {
    fn unique(lines: &[RevisionLine]) -> BTreeMap<&str, Option<usize>> {
        let mut result = BTreeMap::new();
        for (i, line) in lines.iter().enumerate() {
            result
                .entry(line.text.as_str())
                .and_modify(|p| *p = None)
                .or_insert(Some(i));
        }
        result
    }
    let positions = unique(new);
    let mut pairs = Vec::new();
    for (text, i) in unique(old) {
        if let (Some(i), Some(&Some(j))) = (i, positions.get(text)) {
            pairs.push((i, j));
        }
    }
    pairs.sort_unstable();
    let mut tails: Vec<usize> = Vec::new();
    let mut previous = Vec::with_capacity(pairs.len());
    for (k, &(_, j)) in pairs.iter().enumerate() {
        let slot = tails.partition_point(|&t| pairs[t].1 < j);
        previous.push(slot.checked_sub(1).map(|i| tails[i]));
        if slot == tails.len() {
            tails.push(k);
        } else {
            tails[slot] = k;
        }
    }
    let mut result = Vec::with_capacity(tails.len());
    let mut cursor = tails.last().copied();
    while let Some(k) = cursor {
        result.push(pairs[k]);
        cursor = previous[k];
    }
    result.reverse();
    result
}

fn revisions(old: &[RevisionLine], new: &[RevisionLine]) -> Vec<TextRevision> {
    let mut result = Vec::new();
    let (mut a, mut b) = (0, 0);
    for (i, j) in anchors(old, new)
        .into_iter()
        .chain([(old.len(), new.len())])
    {
        let (mut end_a, mut end_b) = (i, j);
        // Repeated lines often surround an edit. Strip only equal edges, retaining
        // ambiguous interiors for human review, including duplicate-line deletions.
        while a < end_a && b < end_b && old[a].text == new[b].text {
            a += 1;
            b += 1;
        }
        while a < end_a && b < end_b && old[end_a - 1].text == new[end_b - 1].text {
            end_a -= 1;
            end_b -= 1;
        }
        if a != end_a || b != end_b {
            result.push(TextRevision {
                old: old[a..end_a].to_vec(),
                new: new[b..end_b].to_vec(),
                old_context: if a == end_a {
                    old.get(a).or_else(|| old.last()).cloned()
                } else {
                    None
                },
                new_context: if b == end_b {
                    new.get(b).or_else(|| new.last()).cloned()
                } else {
                    None
                },
            });
        }
        a = i + 1;
        b = j + 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(page: usize, text: &str) -> RevisionLine {
        RevisionLine {
            page,
            text: text.into(),
            rect: RectPt {
                x: 1.,
                y: 2.,
                w: 3.,
                h: 4.,
            },
        }
    }

    #[test]
    fn page_offsets_do_not_hide_one_added_line_or_duplicate_deletion() {
        let old = [line(1, "A"), line(2, "B"), line(2, "B"), line(2, "C")];
        let new = [line(1, "追加"), line(2, "A"), line(3, "B"), line(3, "C")];
        let changes = revisions(&old, &new);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].new, [new[0].clone()]);
        assert_eq!(changes[0].old_context.as_ref(), Some(&old[0]));
        assert_eq!(changes[1].old, [old[2].clone()]);
        assert_eq!(changes[1].new_context.as_ref(), Some(&new[3]));
        assert!(revisions(&old, &old).is_empty());
    }

    #[test]
    fn empty_editions_end_deletions_and_reorders_are_visible() {
        let a = line(1, "first");
        let b = line(2, "second");
        let old = [a.clone(), b.clone()];
        assert_eq!(revisions(&old, &[])[0].old, old);
        assert_eq!(revisions(&[], &old)[0].new, old);
        let removed = revisions(&old, std::slice::from_ref(&a));
        assert_eq!(removed[0].new_context.as_ref(), Some(&a));
        assert_eq!(revisions(&old, &[b, a]).len(), 2);
    }

    #[test]
    fn big_books_keep_the_matching_tail_without_a_global_matrix() {
        let old: Vec<_> = (0..10000).map(|i| line(i + 1, &format!("r{i}"))).collect();
        let mut new = old.clone();
        new.insert(100, line(100, "inserted"));
        let changes = revisions(&old, &new);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].new.len(), 1);
    }
}
