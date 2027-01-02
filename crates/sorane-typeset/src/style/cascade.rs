// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS cascade resolution, specificity/layer ordering, and logical property normalization.

use std::collections::{BTreeMap, HashMap};

use crate::{
    css::{
        RawDeclaration, StyleRule, Stylesheet, parse_inline_style,
        selector::{
            ComplexSelector, DomSiblingIndex, PseudoElement, SimpleSelector, Specificity,
            matches_selector_with_index,
        },
        values::resolve_vars_cow,
    },
    dom::{Dom, NodeId},
};

use super::{
    properties::{apply_property, parse_writing_mode, resolve_font_size_pt},
    types::{ComputedStyle, Direction, PseudoStyles, StyledTree},
    ua_print_stylesheet_cached,
};

const MAX_CASCADE_DEPTH: usize = 256;

#[derive(Clone, Copy)]
struct DeclPriority {
    important_origin: u8,
    layer_rank: usize,
    specificity: Specificity,
    source_order: usize,
}

impl DeclPriority {
    fn key(self) -> (u8, usize, Specificity, usize) {
        (
            self.important_origin,
            self.layer_rank,
            self.specificity,
            self.source_order,
        )
    }
}

struct MatchedDecl<'a> {
    decl: &'a RawDeclaration,
    priority: DeclPriority,
}

#[derive(Clone, Copy)]
struct IndexedSelector<'a> {
    rule: &'a StyleRule,
    sel: &'a ComplexSelector,
    effective_decls_idx: usize,
    is_ua: bool,
    normal_layer_rank: usize,
    important_layer_rank: usize,
}

#[derive(Default)]
struct RuleBucket<'a> {
    by_id: BTreeMap<&'a str, Vec<IndexedSelector<'a>>>,
    by_class: BTreeMap<&'a str, Vec<IndexedSelector<'a>>>,
    by_tag: BTreeMap<&'a str, Vec<IndexedSelector<'a>>>,
    universal: Vec<IndexedSelector<'a>>,
    count: usize,
}

impl<'a> RuleBucket<'a> {
    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn insert(&mut self, item: IndexedSelector<'a>) {
        // Skip selectors that can never match in print media (`:hover`, `:focus`, etc.).
        if item.sel.parts.iter().any(|(comp, _)| {
            comp.simples
                .iter()
                .any(|s| matches!(s, SimpleSelector::NeverMatchInPrint))
        }) {
            return;
        }
        self.count += 1;
        let Some((rightmost, _)) = item.sel.parts.last() else {
            self.universal.push(item);
            return;
        };
        for simple in &rightmost.simples {
            if let SimpleSelector::Id(id) = simple {
                self.by_id.entry(id.as_str()).or_default().push(item);
                return;
            }
        }
        for simple in &rightmost.simples {
            if let SimpleSelector::Class(cls) = simple {
                self.by_class.entry(cls.as_str()).or_default().push(item);
                return;
            }
        }
        for simple in &rightmost.simples {
            if let SimpleSelector::Type(tag) = simple {
                self.by_tag.entry(tag.as_str()).or_default().push(item);
                return;
            }
        }
        self.universal.push(item);
    }

    fn collect_into(
        &self,
        dom: &Dom,
        sib_index: &DomSiblingIndex,
        node_id: NodeId,
        rule_decls: &[Vec<&'a RawDeclaration>],
        matched: &mut Vec<MatchedDecl<'a>>,
    ) {
        const MAX_MATCHED_DECLS_PER_ELEMENT: usize = 2048;
        if self.is_empty() {
            return;
        }
        let Some(el) = dom.element(node_id) else {
            return;
        };
        // Deduplicate matched rules per element (keyed by rule pointer) keeping only the
        // highest-specificity matching selector per rule, preventing S * D amplification.
        // Most elements match only a handful of rules, so a flat Vec avoids per-element HashMap hashing.
        let mut winning_rules: Vec<(usize, IndexedSelector<'a>)> = Vec::new();
        let mut visit = |candidates: &[IndexedSelector<'a>]| {
            for &item in candidates {
                let rule_key = item.rule as *const StyleRule as usize;
                let existing_pos = winning_rules.iter().position(|(k, _)| *k == rule_key);
                if let Some(pos) = existing_pos
                    && winning_rules[pos].1.sel.specificity >= item.sel.specificity
                {
                    continue;
                }
                if matches_selector_with_index(dom, sib_index, node_id, item.sel) {
                    if let Some(pos) = existing_pos {
                        winning_rules[pos].1 = item;
                    } else {
                        winning_rules.push((rule_key, item));
                    }
                }
            }
        };

        if let Some(ref id) = el.id
            && let Some(cands) = self.by_id.get(id.as_str())
        {
            visit(cands);
        }
        if !self.by_class.is_empty() {
            for cls in &el.classes {
                if let Some(cands) = self.by_class.get(cls.as_str()) {
                    visit(cands);
                }
            }
        }
        if let Some(cands) = self.by_tag.get(el.tag.as_str()) {
            visit(cands);
        }
        if !self.universal.is_empty() {
            visit(&self.universal);
        }

        if winning_rules.is_empty() {
            return;
        }
        // Emit pre-deduplicated effective declarations for each matched rule.
        winning_rules.sort_by_key(|(_, r)| (r.is_ua, r.rule.source_order));
        for (_, item) in winning_rules {
            let decls = rule_decls
                .get(item.effective_decls_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for &decl in decls {
                if matched.len() >= MAX_MATCHED_DECLS_PER_ELEMENT {
                    return;
                }
                let (important_origin, layer_rank) = if item.is_ua {
                    (if decl.important { 3 } else { 0 }, 0)
                } else if decl.important {
                    (2, item.important_layer_rank)
                } else {
                    (1, item.normal_layer_rank)
                };
                matched.push(MatchedDecl {
                    decl,
                    priority: DeclPriority {
                        important_origin,
                        layer_rank,
                        specificity: item.sel.specificity,
                        source_order: item.rule.source_order,
                    },
                });
            }
        }
    }
}

/// Keep the last normal and last important declaration per name in each rule.
/// The `font` shorthand needs earlier candidates until variable substitution and grammar validation.
fn dedup_rule_declarations(declarations: &[RawDeclaration]) -> Vec<&RawDeclaration> {
    if declarations.len() <= 1 {
        return declarations.iter().collect();
    }
    let mut last_idx_by_key: HashMap<(&str, bool), usize> =
        HashMap::with_capacity(declarations.len());
    for (idx, decl) in declarations.iter().enumerate() {
        last_idx_by_key.insert((decl.name.as_str(), decl.important), idx);
    }
    declarations
        .iter()
        .enumerate()
        .filter_map(|(idx, decl)| {
            if decl.name == "font"
                || last_idx_by_key.get(&(decl.name.as_str(), decl.important)) == Some(&idx)
            {
                Some(decl)
            } else {
                None
            }
        })
        .collect()
}

struct SelectorIndex<'a> {
    normal: RuleBucket<'a>,
    before: RuleBucket<'a>,
    after: RuleBucket<'a>,
    footnote_call: RuleBucket<'a>,
    footnote_marker: RuleBucket<'a>,
    first_letter: RuleBucket<'a>,
    first_line: RuleBucket<'a>,
    rule_decls: Vec<Vec<&'a RawDeclaration>>,
    author_layer_len: usize,
    author_rule_len: usize,
}

impl<'a> SelectorIndex<'a> {
    fn build(ua: &'a Stylesheet, author: &'a Stylesheet) -> Self {
        let mut idx = Self {
            normal: RuleBucket::default(),
            before: RuleBucket::default(),
            after: RuleBucket::default(),
            footnote_call: RuleBucket::default(),
            footnote_marker: RuleBucket::default(),
            first_letter: RuleBucket::default(),
            first_line: RuleBucket::default(),
            rule_decls: Vec::with_capacity(ua.style_rules.len() + author.style_rules.len()),
            author_layer_len: author.layer_order.len(),
            author_rule_len: author.style_rules.len(),
        };
        for rule in &ua.style_rules {
            let effective_decls_idx = idx.rule_decls.len();
            idx.rule_decls
                .push(dedup_rule_declarations(&rule.declarations));
            for sel in &rule.selectors.0 {
                idx.insert(IndexedSelector {
                    rule,
                    sel,
                    effective_decls_idx,
                    is_ua: true,
                    normal_layer_rank: 0,
                    important_layer_rank: 0,
                });
            }
        }
        for rule in &author.style_rules {
            let effective_decls_idx = idx.rule_decls.len();
            idx.rule_decls
                .push(dedup_rule_declarations(&rule.declarations));
            let normal_layer_rank = layer_rank(author, rule.layer.as_deref(), false);
            let important_layer_rank = layer_rank(author, rule.layer.as_deref(), true);
            for sel in &rule.selectors.0 {
                idx.insert(IndexedSelector {
                    rule,
                    sel,
                    effective_decls_idx,
                    is_ua: false,
                    normal_layer_rank,
                    important_layer_rank,
                });
            }
        }
        idx
    }

    fn insert(&mut self, item: IndexedSelector<'a>) {
        match item.sel.pseudo_element {
            None => self.normal.insert(item),
            Some(PseudoElement::Before) => self.before.insert(item),
            Some(PseudoElement::After) => self.after.insert(item),
            Some(PseudoElement::FootnoteCall) => self.footnote_call.insert(item),
            Some(PseudoElement::FootnoteMarker) => self.footnote_marker.insert(item),
            Some(PseudoElement::FirstLetter) => self.first_letter.insert(item),
            Some(PseudoElement::FirstLine) => self.first_line.insert(item),
            Some(PseudoElement::Marker) => {}
        }
    }

    fn bucket(&self, pseudo: Option<PseudoElement>) -> Option<&RuleBucket<'a>> {
        match pseudo {
            None => Some(&self.normal),
            Some(PseudoElement::Before) => Some(&self.before),
            Some(PseudoElement::After) => Some(&self.after),
            Some(PseudoElement::FootnoteCall) => Some(&self.footnote_call),
            Some(PseudoElement::FootnoteMarker) => Some(&self.footnote_marker),
            Some(PseudoElement::FirstLetter) => Some(&self.first_letter),
            Some(PseudoElement::FirstLine) => Some(&self.first_line),
            Some(PseudoElement::Marker) => None,
        }
    }
}

/// Run CSS cascade and logical-axis normalization over `dom` using UA + author `stylesheet`.
pub fn compute_styles(dom: &Dom, author: &Stylesheet) -> StyledTree {
    let ua = ua_print_stylesheet_cached();
    let index = SelectorIndex::build(ua, author);
    let sib_index = DomSiblingIndex::new(dom);
    let count = dom.nodes.len();
    let mut styles = vec![ComputedStyle::default(); count];
    let mut pseudos = vec![PseudoStyles::default(); count];

    if let Some(html_id) = dom.document_element() {
        let base = ComputedStyle::default();
        // Iterative pre-order stack: `(node_id, parent_node_id, root_font_size_pt, depth)`.
        let mut stack: Vec<(NodeId, Option<NodeId>, f32, usize)> = vec![(html_id, None, 12.0, 0)];
        while let Some((node_id, parent_id, root_font_size_pt, depth)) = stack.pop() {
            if depth >= MAX_CASCADE_DEPTH || dom.element(node_id).is_none() {
                continue;
            }
            let is_root = node_id == html_id;
            let parent_style = match parent_id {
                Some(pid) => &styles[pid.0],
                None => &base,
            };
            let mut style = resolve_element_style(
                dom,
                &sib_index,
                node_id,
                parent_style,
                root_font_size_pt,
                &index,
                None,
            );
            let next_root_fs = if is_root {
                style.font_size_pt
            } else {
                root_font_size_pt
            };
            if is_root && (next_root_fs - 12.0).abs() > 1e-4 {
                style.inherited_ext_mut().root_font_size_pt = next_root_fs;
            }

            let pseudo_set = PseudoStyles {
                before: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::Before,
                ),
                after: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::After,
                ),
                footnote_call: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::FootnoteCall,
                ),
                footnote_marker: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::FootnoteMarker,
                ),
                first_letter: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::FirstLetter,
                ),
                first_line: resolve_pseudo_if_matched(
                    dom,
                    &sib_index,
                    node_id,
                    &style,
                    next_root_fs,
                    &index,
                    PseudoElement::FirstLine,
                ),
            };

            styles[node_id.0] = style;
            pseudos[node_id.0] = pseudo_set;

            let children = &dom.node(node_id).children;
            for &child in children.iter().rev() {
                stack.push((child, Some(node_id), next_root_fs, depth + 1));
            }
        }
    }

    StyledTree { styles, pseudos }
}

fn layer_rank(sheet: &Stylesheet, layer: Option<&str>, important: bool) -> usize {
    let max_layers = sheet.layer_order.len();
    let base_rank = match layer {
        Some(name) => sheet
            .layer_order
            .iter()
            .position(|l| l == name)
            .unwrap_or(max_layers),
        None => max_layers + 1,
    };
    if important {
        // Important layered declarations invert layer priority relative to normal order.
        (max_layers + 2).saturating_sub(base_rank)
    } else {
        base_rank
    }
}

fn collect_matching_decls<'a>(
    dom: &Dom,
    sib_index: &DomSiblingIndex,
    node_id: NodeId,
    index: &SelectorIndex<'a>,
    inline_decls: &'a [RawDeclaration],
    pseudo: Option<PseudoElement>,
) -> Vec<MatchedDecl<'a>> {
    let mut matched = Vec::new();
    if let Some(bucket) = index.bucket(pseudo) {
        bucket.collect_into(dom, sib_index, node_id, &index.rule_decls, &mut matched);
    }

    if pseudo.is_none() {
        for (idx, decl) in inline_decls.iter().take(256).enumerate() {
            matched.push(MatchedDecl {
                decl,
                priority: DeclPriority {
                    important_origin: if decl.important { 2 } else { 1 },
                    layer_rank: index.author_layer_len + 3,
                    specificity: Specificity(u16::MAX, 0, 0),
                    source_order: index.author_rule_len + idx,
                },
            });
        }
    }

    matched.sort_by_key(|m| m.priority.key());
    matched
}

fn resolve_pseudo_if_matched(
    dom: &Dom,
    sib_index: &DomSiblingIndex,
    node_id: NodeId,
    parent_style: &ComputedStyle,
    root_font_size_pt: f32,
    index: &SelectorIndex<'_>,
    pseudo: PseudoElement,
) -> Option<ComputedStyle> {
    if index.bucket(Some(pseudo)).is_none_or(RuleBucket::is_empty) {
        return None;
    }
    let matched = collect_matching_decls(dom, sib_index, node_id, index, &[], Some(pseudo));
    if matched.is_empty() {
        return None;
    }
    Some(apply_matched_decls(
        parent_style,
        root_font_size_pt,
        &matched,
    ))
}

fn resolve_element_style(
    dom: &Dom,
    sib_index: &DomSiblingIndex,
    node_id: NodeId,
    parent_style: &ComputedStyle,
    root_font_size_pt: f32,
    index: &SelectorIndex<'_>,
    pseudo: Option<PseudoElement>,
) -> ComputedStyle {
    let inline_decls = if pseudo.is_none() {
        dom.attr(node_id, "style")
            .map(parse_inline_style)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let matched = collect_matching_decls(dom, sib_index, node_id, index, &inline_decls, pseudo);
    let mut style = apply_matched_decls(parent_style, root_font_size_pt, &matched);
    if pseudo.is_none() {
        if let Some(lang) = dom.attr(node_id, "lang").filter(|l| !l.trim().is_empty()) {
            style.lang = Some(lang.trim().to_owned());
        }
        if !matched
            .iter()
            .any(|m| m.decl.name.eq_ignore_ascii_case("direction"))
            && let Some(dir) = dom.attr(node_id, "dir")
        {
            match dir.trim().to_ascii_lowercase().as_str() {
                "rtl" => style.direction = Direction::Rtl,
                "ltr" => style.direction = Direction::Ltr,
                _ => {}
            }
        }
        if style.footnote_stream.is_none() {
            if let Some(stream) = dom
                .attr(node_id, "data-footnote-stream")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                style.footnote_stream = Some(stream.to_owned());
            } else if let Some(stream) = style
                .custom_properties
                .get("--sorane-footnote-stream")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                style.footnote_stream = Some(stream.to_owned());
            }
        }
    }
    style
}

fn is_reserved_internal_custom_prop(name: &str) -> bool {
    name.starts_with("--sorane-local-")
        || matches!(
            name,
            "--sorane-quotes"
                | "--sorane-content-raw"
                | "--sorane-caption-side"
                | "--sorane-overflow-wrap"
                | "--sorane-border-spacing"
                | "--sorane-table-layout"
                | "--sorane-vertical-align"
                | "--sorane-aspect-ratio"
        )
}

fn apply_matched_decls(
    parent_style: &ComputedStyle,
    root_font_size_pt: f32,
    matched: &[MatchedDecl<'_>],
) -> ComputedStyle {
    const MAX_CUSTOM_PROPS_PER_ELEMENT: usize = 256;
    const MAX_CUSTOM_PROP_VALUE_BYTES: usize = 8 * 1024;
    const MAX_TOTAL_CUSTOM_PROP_BYTES: usize = 32 * 1024;

    let mut style = ComputedStyle::inherit_from(parent_style);
    if matched.is_empty() {
        return style;
    }
    let mut winners: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    let mut custom_bytes: Option<usize> = None;

    // Collapse to winning declaration per property name in ascending cascade priority order.
    for m in matched {
        if m.decl.name.starts_with("--") {
            if is_reserved_internal_custom_prop(&m.decl.name) {
                continue;
            }
            if m.decl.value.len() > MAX_CUSTOM_PROP_VALUE_BYTES {
                continue;
            }
            let total_bytes = *custom_bytes.get_or_insert_with(|| {
                style
                    .custom_properties
                    .iter()
                    .map(|(k, v)| k.len() + v.len())
                    .sum()
            });
            let entry_bytes = m.decl.name.len() + m.decl.value.len();
            if let Some(prev) = style.custom_properties.get(&m.decl.name) {
                let prev_bytes = m.decl.name.len() + prev.len();
                let next_total = total_bytes
                    .saturating_sub(prev_bytes)
                    .saturating_add(entry_bytes);
                if next_total <= MAX_TOTAL_CUSTOM_PROP_BYTES {
                    custom_bytes = Some(next_total);
                    style
                        .custom_properties
                        .insert(m.decl.name.clone(), m.decl.value.clone());
                }
            } else if style.custom_properties.len() < MAX_CUSTOM_PROPS_PER_ELEMENT
                && total_bytes.saturating_add(entry_bytes) <= MAX_TOTAL_CUSTOM_PROP_BYTES
            {
                custom_bytes = Some(total_bytes + entry_bytes);
                style
                    .custom_properties
                    .insert(m.decl.name.clone(), m.decl.value.clone());
            }
        } else {
            let is_author = matches!(m.priority.important_origin, 1 | 2);
            winners.insert(m.decl.name.as_str(), (m.decl.value.as_str(), is_author));
        }
    }

    // Resolve variables first. Expand only the last valid font shorthand, then
    // replay higher-priority longhands in the original (stable) cascade order.
    let expanded;
    if winners.remove("font").is_some() {
        for (pos, m) in matched
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| m.decl.name == "font")
        {
            let value = resolve_vars_cow(&m.decl.value, &style.custom_properties);
            let Some(fields) =
                super::font_shorthand::expand(&value, parent_style.font_size_pt, root_font_size_pt)
            else {
                continue;
            };
            expanded = fields.map(|(name, value)| (name, value.to_owned()));
            let author = matches!(m.priority.important_origin, 1 | 2);
            style.font_variant_features.clear();
            winners.retain(|name, _| !name.starts_with("font-variant-"));
            for (name, value) in &expanded {
                winners.insert(*name, (value.as_str(), author));
            }
            for later in &matched[pos + 1..] {
                let name = later.decl.name.as_str();
                if name.starts_with("font-") || name == "line-height" {
                    let author = matches!(later.priority.important_origin, 1 | 2);
                    winners.insert(name, (later.decl.value.as_str(), author));
                }
            }
            break;
        }
    }

    // Pass 1: resolve font-size and writing-mode before dependent/physical-to-logical mappings.
    if let Some(&(raw_fs, is_author)) = winners.get("font-size") {
        let resolved = resolve_vars_cow(raw_fs, &style.custom_properties);
        if let Some(pt) =
            resolve_font_size_pt(&resolved, parent_style.font_size_pt, root_font_size_pt)
            && pt.is_finite()
            && pt > 0.0
        {
            style.font_size_pt = pt.clamp(0.5, 1000.0);
            if is_author {
                style.local_ext_mut().explicit_font_size = true;
            }
        }
    }
    if let Some(&(raw_wm, _)) = winners.get("writing-mode") {
        let resolved = resolve_vars_cow(raw_wm, &style.custom_properties);
        style.writing_mode = parse_writing_mode(&resolved, style.writing_mode);
    }

    let wm = style.writing_mode;
    let fs = style.font_size_pt;

    // Physical and logical margins/borders can target the same edge. Keep only the last
    // winning occurrence of each margin/border property name while preserving relative cascade order.
    let is_margin = |name: &str| name == "margin" || name.starts_with("margin-");
    let is_border = |name: &str| {
        (name == "border" || name.starts_with("border-"))
            && !name.ends_with("-radius")
            && name != "border-collapse"
            && name != "border-spacing"
    };
    let mut last_mb_pos: Vec<(&str, usize)> = Vec::new();
    for (idx, m) in matched.iter().enumerate() {
        let name = m.decl.name.as_str();
        if is_margin(name) || is_border(name) {
            if let Some(slot) = last_mb_pos.iter_mut().find(|(k, _)| *k == name) {
                slot.1 = idx;
            } else {
                last_mb_pos.push((name, idx));
            }
        }
    }
    if !last_mb_pos.is_empty() {
        for (idx, m) in matched.iter().enumerate() {
            let name = m.decl.name.as_str();
            if (is_margin(name) || is_border(name))
                && last_mb_pos.iter().any(|&(k, pos)| k == name && pos == idx)
            {
                let val = resolve_vars_cow(&m.decl.value, &style.custom_properties);
                apply_property(&mut style, name, &val, wm, fs, root_font_size_pt);
            }
        }
    }

    // Pass 2: apply all remaining declarations in deterministic BTreeMap key order,
    // except apply shorthands before longhands by checking shorthands first.
    let mut deferred_longhands: Vec<(&str, &str)> = Vec::new();
    for (&name, &(raw_val, _)) in &winners {
        if is_margin(name) || is_border(name) || matches!(name, "font-size" | "writing-mode") {
            continue;
        }
        if is_shorthand(name) {
            let val = resolve_vars_cow(raw_val, &style.custom_properties);
            apply_property(&mut style, name, &val, wm, fs, root_font_size_pt);
        } else {
            deferred_longhands.push((name, raw_val));
        }
    }
    for (name, raw_val) in deferred_longhands {
        let val = resolve_vars_cow(raw_val, &style.custom_properties);
        apply_property(&mut style, name, &val, wm, fs, root_font_size_pt);
    }

    style
}

fn is_shorthand(name: &str) -> bool {
    matches!(
        name,
        "margin"
            | "padding"
            | "margin-block"
            | "margin-inline"
            | "padding-block"
            | "padding-inline"
            | "border"
            | "border-width"
            | "border-color"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "border-block-start"
            | "border-block-end"
            | "border-inline-start"
            | "border-inline-end"
            | "text-emphasis"
            | "-webkit-text-emphasis"
            | "gap"
            | "flex"
            | "place-items"
            | "columns"
    )
}
