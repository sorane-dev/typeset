// SPDX-License-Identifier: MIT OR Apache-2.0

//! Automatic Table of Contents (`auto-toc`) and Gojuon / alphabetical back-of-book index layout.

use std::collections::BTreeMap;

use crate::{
    box_tree::{BoxId, LayoutBox},
    inline::{
        HorizontalTextPolicy, InlineLayoutOptions, InlineSpan, PaintColor, parse_css_paint_color,
    },
    style::{BreakInside, TextAlign},
};

use super::{
    Paginator,
    types::{self, AnchorTarget, IndexEntry, SemanticTag, compress_page_ranges, parse_column_rule},
};

impl<'a> Paginator<'a> {
    pub(in crate::layout) fn record_index_marker(&mut self, b: &LayoutBox) {
        let Some(nid) = b.dom_node else {
            return;
        };
        let raw_term = self
            .doc
            .dom
            .attr(nid, "data-index-term")
            .or_else(|| self.doc.dom.attr(nid, "data-index"));
        let Some(raw_term) = raw_term else {
            return;
        };
        if !self.recorded_index_boxes.insert(b.id) {
            return;
        }
        self.recorded_index_order.push(b.id);
        let term = if raw_term.trim().is_empty() {
            types::collect_plain_text(self.tree, b.id).trim().to_owned()
        } else {
            raw_term.trim().to_owned()
        };
        if term.is_empty() {
            return;
        }
        let subterm = self
            .doc
            .dom
            .attr(nid, "data-index-sub")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sort_key = self
            .doc
            .dom
            .attr(nid, "data-index-sort")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| term.to_lowercase());
        let anchor_id = if let Some(ref id) = b.html_id {
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                false,
            );
            id.clone()
        } else {
            self.index_anchor_seq += 1;
            let id = format!("sorane-idx-{}", self.index_anchor_seq);
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                true,
            );
            id
        };
        self.collected_index_entries.push(IndexEntry {
            sort_key,
            term,
            subterm,
            page_number: self.current.display_page_number,
            anchor_id,
        });
    }

    pub(super) fn is_index_container(&self, b: &LayoutBox) -> bool {
        let Some(nid) = b.dom_node else {
            return false;
        };
        self.doc
            .dom
            .attr(nid, "role")
            .is_some_and(|r| r.eq_ignore_ascii_case("doc-index"))
            || self.doc.dom.attr(nid, "data-index-target").is_some()
            || self.doc.dom.has_class(nid, "sorane-index")
    }

    pub(in crate::layout) fn record_toc_heading(
        &mut self,
        b: &LayoutBox,
        level: u8,
        prefix: &str,
        plain_title: &str,
    ) {
        if plain_title.is_empty() || !(1..=6).contains(&level) {
            return;
        }
        if let Some(nid) = b.dom_node {
            if self.doc.dom.has_class(nid, "no-toc") || self.doc.dom.has_class(nid, "cover") {
                return;
            }
            let mut cur = Some(nid);
            let mut depth = 0usize;
            while let Some(id) = cur {
                if depth >= 64 {
                    break;
                }
                depth += 1;
                if let Some(el) = self.doc.dom.element(id) {
                    if let Some(role) = el.attr("role")
                        && (role.eq_ignore_ascii_case("doc-toc")
                            || role.eq_ignore_ascii_case("doc-cover")
                            || role.eq_ignore_ascii_case("doc-colophon"))
                    {
                        return;
                    }
                    if let Some(dt) = el.attr("data-toc")
                        && dt.trim().eq_ignore_ascii_case("false")
                    {
                        return;
                    }
                }
                cur = self.doc.dom.node(id).parent;
            }
        }
        let anchor_id = if let Some(ref existing) = b.html_id {
            existing.clone()
        } else {
            self.toc_anchor_seq += 1;
            let id = format!("sorane-toc-h-{}", self.toc_anchor_seq);
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                true,
            );
            id
        };
        self.collected_toc_entries.push(types::TocEntry {
            level,
            prefix: prefix.to_owned(),
            title: plain_title.to_owned(),
            anchor_id,
            display_page_number: self.current.display_page_number,
        });
    }

    fn has_descendant_list(&self, root: &LayoutBox) -> bool {
        let mut stack: Vec<BoxId> = root.children.clone();
        let mut visited = 0usize;
        while let Some(cid) = stack.pop() {
            visited += 1;
            if visited > 1024 {
                break;
            }
            let child = self.tree.get(cid);
            if matches!(child.tag.as_deref(), Some("ul" | "ol")) {
                return true;
            }
            stack.extend_from_slice(&child.children);
        }
        false
    }

    pub(super) fn is_auto_toc_container(&self, b: &LayoutBox) -> bool {
        let Some(nid) = b.dom_node else {
            return false;
        };
        let is_doc_toc = self
            .doc
            .dom
            .attr(nid, "role")
            .is_some_and(|r| r.eq_ignore_ascii_case("doc-toc"));
        if !is_doc_toc {
            return false;
        }
        let has_auto = self
            .doc
            .dom
            .attr(nid, "data-toc-auto")
            .is_some_and(|v| !v.trim().eq_ignore_ascii_case("false"));
        has_auto && !self.has_descendant_list(b)
    }

    pub(super) fn layout_auto_toc_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        self.used_forward_refs = true;

        // First render any authored children (e.g. `<h1>目次</h1>` or `<h2>Contents</h2>`).
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }

        let max_depth = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-toc-depth"))
            .and_then(|raw| raw.trim().parse::<u8>().ok())
            .map(|d| d.clamp(1, 6))
            .unwrap_or(2);

        let is_vertical = self.doc.reading_progression.is_vertical();
        let raw_leader = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-toc-leader"))
            .or_else(|| {
                b.style
                    .custom_properties
                    .get("--sorane-toc-leader")
                    .map(String::as_str)
            });
        let leader_pattern = raw_leader
            .map(|s| {
                let t = s.trim();
                t.strip_prefix('"')
                    .and_then(|u| u.strip_suffix('"'))
                    .or_else(|| t.strip_prefix('\'').and_then(|u| u.strip_suffix('\'')))
                    .unwrap_or(t)
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_vertical {
                    "・".to_owned()
                } else {
                    ".".to_owned()
                }
            });

        let entries: Vec<types::TocEntry> = self
            .known_toc_entries
            .iter()
            .filter(|e| e.level <= max_depth)
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }

        let fs = b.style.font_size_pt.clamp(7.5, 18.0);
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);
        let color_rgba = paint.to_rgba_fallback();
        let leader_paint = PaintColor::rgb(120, 120, 120);
        let leader_color = leader_paint.to_rgba_fallback();
        let lh_mult = types::resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.45);
        let h_policy = HorizontalTextPolicy::from(&b.style);
        let v_spacing: crate::vertical::VerticalSpacing = (&b.style).into();

        for entry in entries {
            let extra_indent = f32::from(entry.level.saturating_sub(1)) * fs * 1.2;
            let entry_indent = indent_pt + extra_indent;
            let href = Some(format!("#{}", entry.anchor_id));
            let label = format!("{}{}", entry.prefix, entry.title);
            let page_text = entry.display_page_number.to_string();
            let bold = entry.level == 1;

            if is_vertical {
                let items = vec![
                    crate::vertical::VerticalInlineItem::Text {
                        text: label,
                        font_size_pt: fs,
                        bold,
                        mono: false,
                        font_family: b.style.font_family.clone(),
                        color: color_rgba,
                        orientation: b.style.text_orientation,
                        emphasis: None,
                        href: href.clone(),
                        footnote_call: None,
                        underline: false,
                        line_through: false,
                        inline_bg: None,
                        letter_spacing_pt: b.style.letter_spacing_pt,
                    },
                    crate::vertical::VerticalInlineItem::Leader {
                        pattern: leader_pattern.clone(),
                        font_size_pt: fs,
                        color: leader_color,
                        font_family: b.style.font_family.clone(),
                    },
                    crate::vertical::VerticalInlineItem::Text {
                        text: page_text,
                        font_size_pt: fs,
                        bold,
                        mono: false,
                        font_family: b.style.font_family.clone(),
                        color: color_rgba,
                        orientation: b.style.text_orientation,
                        emphasis: None,
                        href,
                        footnote_call: None,
                        underline: false,
                        line_through: false,
                        inline_bg: None,
                        letter_spacing_pt: 0.0,
                    },
                ];
                let max_h = (self.current.vertical_inline_h() - entry_indent).max(24.0);
                let lines = crate::vertical::layout_vertical_with_spacing(
                    &items,
                    max_h,
                    v_spacing,
                    b.style.hanging_punctuation,
                    lh_mult,
                    crate::vertical::VerticalLayoutOptions::default(),
                    self.fonts,
                );
                self.emit_vertical_lines_paginated(
                    &lines,
                    None,
                    b.style.lang.as_deref(),
                    &SemanticTag::Paragraph,
                    entry_indent,
                );
            } else {
                let spans = vec![
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        lang: b.style.lang.clone(),
                        href: href.clone(),
                        ..InlineSpan::plain_paint(label, fs, bold, false, paint.clone())
                    },
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        leader_pattern: Some(leader_pattern.clone()),
                        ..InlineSpan::plain_paint(
                            String::new(),
                            fs,
                            false,
                            false,
                            leader_paint.clone(),
                        )
                    },
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        href,
                        ..InlineSpan::plain_paint(page_text, fs, bold, false, paint.clone())
                    },
                ];
                let max_w = (self.effective_content_w() - entry_indent).max(48.0);
                let lines = crate::inline::layout_inline_spans_with_policy_session(
                    &spans,
                    max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(lh_mult),
                        first_line_indent_pt: 0.0,
                    },
                    h_policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &lines,
                    entry_indent,
                    &SemanticTag::Paragraph,
                    1,
                    1,
                    BreakInside::Auto,
                );
            }
        }
    }

    pub(super) fn layout_index_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        self.used_forward_refs = true;

        // First render any authored children (such as an `<h2>索引</h2>` heading).
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }

        let entries: Vec<IndexEntry> = self.known_index_entries.to_vec();
        if entries.is_empty() {
            return;
        }

        let enter_cols = self.resolve_effective_column_count(&b.style);
        if let Some(cols) = enter_cols {
            self.current.col_count = cols;
            self.current.col_gap_pt = b.style.column_gap_pt.unwrap_or(18.0);
            self.current.col_rule = b.style.column_rule.as_deref().and_then(parse_column_rule);
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_top_y = self.current.cursor_y;
            self.current.col_max_y = self.current.cursor_y;
            self.current.col_limit_y = None;
        }

        let group_attr = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-index-group"))
            .map(|s| s.trim().to_ascii_lowercase());
        let is_ja_lang = b
            .style
            .lang
            .as_deref()
            .is_some_and(|l| l.len() >= 2 && l[..2].eq_ignore_ascii_case("ja"))
            || self
                .doc
                .dom
                .lang()
                .is_some_and(|l| l.len() >= 2 && l[..2].eq_ignore_ascii_case("ja"));
        let has_kana_entries = entries.iter().any(|e| {
            e.sort_key
                .chars()
                .chain(e.term.chars())
                .any(|c| matches!(c, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30F6}'))
        });
        let use_gojuon = match group_attr.as_deref() {
            Some("none" | "false" | "off") => false,
            Some("gojuon" | "kana" | "ja" | "auto") => true,
            _ => is_ja_lang || has_kana_entries,
        };

        #[derive(Default)]
        struct IndexGroup {
            direct_refs: Vec<(usize, String)>,
            subterms: BTreeMap<String, Vec<(usize, String)>>,
        }

        let mut grouped: BTreeMap<(u8, String, String), IndexGroup> = BTreeMap::new();
        for entry in &entries {
            let (grp_rank, norm_key) = if use_gojuon {
                let (rank, _) = crate::ja::ja_gojuon_group_heading(&entry.sort_key);
                (rank, crate::ja::normalize_ja_gojuon_key(&entry.sort_key))
            } else {
                (0u8, entry.sort_key.clone())
            };
            let group = grouped
                .entry((grp_rank, norm_key, entry.term.clone()))
                .or_default();
            if let Some(ref sub) = entry.subterm {
                group
                    .subterms
                    .entry(sub.clone())
                    .or_default()
                    .push((entry.page_number, entry.anchor_id.clone()));
            } else {
                group
                    .direct_refs
                    .push((entry.page_number, entry.anchor_id.clone()));
            }
        }

        let fs = b.style.font_size_pt.clamp(7.5, 16.0);
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);
        let link_paint = PaintColor::rgb(26, 86, 160);
        let policy = HorizontalTextPolicy::from(&b.style);

        let build_entry_spans =
            |label: &str, refs: &[(usize, String)], bold_term: bool| -> Vec<InlineSpan> {
                let mut spans = vec![InlineSpan {
                    font_family: b.style.font_family.clone(),
                    lang: b.style.lang.clone(),
                    ..InlineSpan::plain_paint(label.to_owned(), fs, bold_term, false, paint.clone())
                }];
                if !refs.is_empty() {
                    let mut page_anchor: BTreeMap<usize, String> = BTreeMap::new();
                    let mut pages: Vec<usize> = Vec::with_capacity(refs.len());
                    for (pg, anchor) in refs {
                        pages.push(*pg);
                        page_anchor.entry(*pg).or_insert_with(|| anchor.clone());
                    }
                    let ranges = compress_page_ranges(&pages);
                    spans.push(InlineSpan {
                        font_family: b.style.font_family.clone(),
                        ..InlineSpan::plain_paint(", ".to_owned(), fs, false, false, paint.clone())
                    });
                    for (idx, (start, end)) in ranges.into_iter().enumerate() {
                        if idx > 0 {
                            spans.push(InlineSpan {
                                font_family: b.style.font_family.clone(),
                                ..InlineSpan::plain_paint(
                                    ", ".to_owned(),
                                    fs,
                                    false,
                                    false,
                                    paint.clone(),
                                )
                            });
                        }
                        let text = if start == end {
                            format!("{start}")
                        } else {
                            format!("{start}\u{2013}{end}")
                        };
                        let href = page_anchor.get(&start).map(|id| format!("#{id}"));
                        spans.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            href,
                            ..InlineSpan::plain_paint(text, fs, false, false, link_paint.clone())
                        });
                    }
                }
                spans
            };

        let mut last_group_rank: Option<u8> = None;
        for ((grp_rank, _sort_key, term), group) in grouped {
            if use_gojuon && last_group_rank != Some(grp_rank) {
                let heading = match grp_rank {
                    0 => "あ",
                    1 => "か",
                    2 => "さ",
                    3 => "た",
                    4 => "な",
                    5 => "は",
                    6 => "ま",
                    7 => "や",
                    8 => "ら",
                    9 => "わ",
                    _ => "英数・記号",
                };
                if last_group_rank.is_some() {
                    self.current.cursor_y += (fs * 0.45).max(3.5);
                }
                let heading_fs = (fs * 1.1).clamp(8.5, 18.0);
                let heading_spans = vec![InlineSpan {
                    font_family: b.style.font_family.clone(),
                    lang: b.style.lang.clone(),
                    ..InlineSpan::plain_paint(
                        heading.to_owned(),
                        heading_fs,
                        true,
                        false,
                        paint.clone(),
                    )
                }];
                let max_w = (self.effective_content_w() - indent_pt).max(48.0);
                let heading_lines = crate::inline::layout_inline_spans_with_policy_session(
                    &heading_spans,
                    max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(1.35),
                        first_line_indent_pt: 0.0,
                    },
                    policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &heading_lines,
                    indent_pt,
                    &SemanticTag::Heading(3),
                    1,
                    1,
                    BreakInside::Avoid,
                );
                self.current.cursor_y += 1.5;
                last_group_rank = Some(grp_rank);
            }
            let max_w = (self.effective_content_w() - indent_pt).max(48.0);
            let spans = build_entry_spans(&term, &group.direct_refs, false);
            let lines = crate::inline::layout_inline_spans_with_policy_session(
                &spans,
                max_w,
                InlineLayoutOptions {
                    align: TextAlign::Left,
                    align_last: crate::style::TextAlignLast::Auto,
                    line_height_override: Some(1.35),
                    first_line_indent_pt: 0.0,
                },
                policy,
                &mut self.shaping.borrow_mut(),
            );
            self.emit_lines_paginated(
                &lines,
                indent_pt,
                &SemanticTag::Paragraph,
                1,
                1,
                BreakInside::Auto,
            );

            for (subterm, sub_refs) in &group.subterms {
                let sub_indent = indent_pt + 14.0;
                let sub_max_w = (self.effective_content_w() - sub_indent).max(48.0);
                let sub_spans = build_entry_spans(subterm, sub_refs, false);
                let sub_lines = crate::inline::layout_inline_spans_with_policy_session(
                    &sub_spans,
                    sub_max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(1.35),
                        first_line_indent_pt: 0.0,
                    },
                    policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &sub_lines,
                    sub_indent,
                    &SemanticTag::Paragraph,
                    1,
                    1,
                    BreakInside::Auto,
                );
            }
            self.current.cursor_y += 1.5;
        }

        if enter_cols.is_some() {
            self.current.mark_col_progress();
            self.current.emit_column_rules();
            self.current.cursor_y = self.current.col_max_y.max(self.current.cursor_y);
            self.current.col_count = 1;
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_rule = None;
        }
        self.current.mark_col_progress();
    }
}
