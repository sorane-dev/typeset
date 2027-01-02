// SPDX-License-Identifier: MIT OR Apache-2.0

//! Tagged PDF / PDF/UA-1 structure tree builders (`Table`, `List`, `Caption`, `/Lang` spans).

use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU16, NonZeroU32},
};

use krilla::tagging::{Identifier, ListNumbering, TableHeaderScope, Tag, TagGroup};

use crate::layout::{DrawItem, HeaderScope, SemanticTag, TableCellTag};

pub(super) fn run_lang_override<'a>(item: &'a DrawItem, doc_lang: Option<&str>) -> Option<&'a str> {
    let DrawItem::TextRun {
        lang: Some(run_lang),
        ..
    } = item
    else {
        return None;
    };
    let trimmed = run_lang.trim();
    if trimmed.is_empty() {
        return None;
    }
    if doc_lang.is_some_and(|dl| dl.eq_ignore_ascii_case(trimmed)) {
        return None;
    }
    Some(trimmed)
}

pub(super) fn wrap_ident_with_lang(ident: Identifier, lang: Option<&str>, target: &mut TagGroup) {
    if let Some(lang) = lang {
        let mut span = TagGroup::new(Tag::Span);
        span.tag.set_lang(Some(lang.to_owned()));
        span.push(ident);
        target.push(span);
    } else {
        target.push(ident);
    }
}

pub(super) fn make_tag_group(tag: &SemanticTag, item: &DrawItem, is_ua1: bool) -> TagGroup {
    match tag {
        SemanticTag::Heading(level) => {
            let lvl = NonZeroU16::new(u16::from((*level).clamp(1, 6))).unwrap_or(NonZeroU16::MIN);
            let title = match item {
                DrawItem::TextRun { text, .. } if !text.trim().is_empty() => {
                    Some(text.trim().to_owned())
                }
                _ if is_ua1 => Some("Heading".to_owned()),
                _ => None,
            };
            TagGroup::new(Tag::Hn(lvl, title))
        }
        SemanticTag::Paragraph => TagGroup::new(Tag::P),
        SemanticTag::BlockQuote => TagGroup::new(Tag::BlockQuote),
        SemanticTag::Code => TagGroup::new(Tag::Code),
        SemanticTag::ListItem => TagGroup::new(Tag::LI),
        SemanticTag::ListLabel => TagGroup::new(Tag::Lbl),
        SemanticTag::ListBody => TagGroup::new(Tag::LBody),
        SemanticTag::Formula { alt } => {
            let alt_opt = if !alt.trim().is_empty() {
                Some(alt.clone())
            } else if is_ua1 {
                Some("Formula".to_owned())
            } else {
                None
            };
            TagGroup::new(Tag::Formula(alt_opt))
        }
        SemanticTag::Table => TagGroup::new(Tag::Table),
        SemanticTag::TableRow => TagGroup::new(Tag::TR),
        SemanticTag::TableHeaderCell => TagGroup::new(Tag::TH(TableHeaderScope::Column)),
        SemanticTag::TableDataCell => TagGroup::new(Tag::TD),
        SemanticTag::StructuredTableCell(cell) => table_cell_group(cell),
        SemanticTag::TableCaption { .. } => TagGroup::new(Tag::Caption),
        SemanticTag::TableFooterBackground { .. } => TagGroup::new(Tag::Section),
        SemanticTag::Figure { alt } => {
            let alt_opt = if !alt.trim().is_empty() {
                Some(alt.clone())
            } else if is_ua1 {
                Some("Figure".to_owned())
            } else {
                None
            };
            TagGroup::new(Tag::Figure(alt_opt))
        }
        SemanticTag::Footnote => TagGroup::new(Tag::Note),
        SemanticTag::List
        | SemanticTag::Section
        | SemanticTag::Document
        | SemanticTag::Artifact => TagGroup::new(Tag::Section),
    }
}

fn span_attr(span: usize) -> Option<NonZeroU32> {
    let span = u32::try_from(span).ok()?;
    NonZeroU32::new(span).filter(|value| value.get() > 1)
}

fn table_cell_group(cell: &TableCellTag) -> TagGroup {
    let rows = span_attr(cell.rowspan);
    let columns = span_attr(cell.colspan);
    if cell.header {
        let scope = match cell.header_scope {
            HeaderScope::Row => TableHeaderScope::Row,
            HeaderScope::Column => TableHeaderScope::Column,
        };
        TagGroup::new(Tag::TH(scope).with_row_span(rows).with_col_span(columns))
    } else {
        TagGroup::new(Tag::TD.with_row_span(rows).with_col_span(columns))
    }
}

struct TaggedTableRow {
    cells: BTreeMap<usize, TagGroup>,
    all_col_header: bool,
}

pub(super) struct TaggedTable {
    pub(super) id: usize,
    caption: Option<TagGroup>,
    rows: BTreeMap<usize, TaggedTableRow>,
}

impl TaggedTable {
    pub(super) fn new(id: usize) -> Self {
        Self {
            id,
            caption: None,
            rows: BTreeMap::new(),
        }
    }

    pub(super) fn push_caption(&mut self, content: Identifier, lang: Option<&str>) {
        let cap = self
            .caption
            .get_or_insert_with(|| TagGroup::new(Tag::Caption));
        wrap_ident_with_lang(content, lang, cap);
    }

    pub(super) fn push(&mut self, cell: &TableCellTag, content: Identifier, lang: Option<&str>) {
        let row = self.rows.entry(cell.row).or_insert_with(|| TaggedTableRow {
            cells: BTreeMap::new(),
            all_col_header: true,
        });
        row.all_col_header &= cell.header && cell.header_scope == HeaderScope::Column;
        let cell_group = row
            .cells
            .entry(cell.column)
            .or_insert_with(|| table_cell_group(cell));
        wrap_ident_with_lang(content, lang, cell_group);
    }

    pub(super) fn finish(self, footer_rows: &BTreeSet<(usize, usize)>) -> TagGroup {
        let mut table = TagGroup::new(Tag::Table);
        // ISO 32000-1 Table 337 & PDF/UA-1 Clause 7.5 require Caption first inside Table.
        if let Some(cap) = self.caption {
            table.push(cap);
        }
        let mut thead_rows = Vec::new();
        let mut tbody_rows = Vec::new();
        let mut tfoot_rows = Vec::new();
        let mut in_leading_header = true;
        for (row_idx, row_data) in self.rows {
            let mut tr = TagGroup::new(Tag::TR);
            for cell in row_data.cells.into_values() {
                tr.push(cell);
            }
            if footer_rows.contains(&(self.id, row_idx)) {
                in_leading_header = false;
                tfoot_rows.push(tr);
            } else if in_leading_header && row_data.all_col_header {
                thead_rows.push(tr);
            } else {
                in_leading_header = false;
                tbody_rows.push(tr);
            }
        }
        if tbody_rows.is_empty() && tfoot_rows.is_empty() {
            for tr in thead_rows {
                table.push(tr);
            }
        } else if !thead_rows.is_empty() || !tfoot_rows.is_empty() {
            if !thead_rows.is_empty() {
                let mut thead = TagGroup::new(Tag::THead);
                for tr in thead_rows {
                    thead.push(tr);
                }
                table.push(thead);
            }
            if !tbody_rows.is_empty() {
                let mut tbody = TagGroup::new(Tag::TBody);
                for tr in tbody_rows {
                    tbody.push(tr);
                }
                table.push(tbody);
            }
            if !tfoot_rows.is_empty() {
                let mut tfoot = TagGroup::new(Tag::TFoot);
                for tr in tfoot_rows {
                    tfoot.push(tr);
                }
                table.push(tfoot);
            }
        } else {
            for tr in tbody_rows {
                table.push(tr);
            }
        }
        table
    }
}

/// Accumulates contiguous list labels/bodies into a proper PDF/UA-1 `L -> LI -> (Lbl, LBody)` tree.
pub(super) struct TaggedList {
    items: Vec<TagGroup>,
    current_li: Option<(Option<TagGroup>, Option<TagGroup>)>,
}

impl TaggedList {
    pub(super) fn new() -> Self {
        Self {
            items: Vec::new(),
            current_li: None,
        }
    }

    fn flush_current_li(&mut self) {
        if let Some((lbl, lbody)) = self.current_li.take() {
            let mut li = TagGroup::new(Tag::LI);
            if let Some(lbl) = lbl {
                li.push(lbl);
            }
            if let Some(lbody) = lbody {
                li.push(lbody);
            }
            self.items.push(li);
        }
    }

    pub(super) fn push_label(&mut self, ident: Identifier, lang: Option<&str>) {
        self.flush_current_li();
        let mut lbl = TagGroup::new(Tag::Lbl);
        wrap_ident_with_lang(ident, lang, &mut lbl);
        self.current_li = Some((Some(lbl), None));
    }

    pub(super) fn push_body(&mut self, ident: Identifier, lang: Option<&str>) {
        let entry = self.current_li.get_or_insert((None, None));
        let lbody = entry.1.get_or_insert_with(|| TagGroup::new(Tag::LBody));
        wrap_ident_with_lang(ident, lang, lbody);
    }

    pub(super) fn push_legacy_item(&mut self, ident: Identifier, lang: Option<&str>) {
        self.flush_current_li();
        let mut li = TagGroup::new(Tag::LI);
        wrap_ident_with_lang(ident, lang, &mut li);
        self.items.push(li);
    }

    pub(super) fn finish(mut self) -> TagGroup {
        self.flush_current_li();
        let mut list = TagGroup::new(Tag::L(ListNumbering::None));
        for li in self.items {
            list.push(li);
        }
        list
    }
}
