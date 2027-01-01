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
        values::{
            LengthPercentage, eval_math_length_pt, parse_box_shorthand_2, parse_box_shorthand_4,
            parse_content_value, parse_counter_ops, parse_length_percentage, parse_string_set,
            resolve_vars,
        },
    },
    dom::{Dom, NodeId},
    font::{
        OpenTypeFeature, canonicalize_features, parse_font_feature_settings,
        parse_font_variation_settings,
    },
};

use super::{
    types::{
        AlignItemsStyle, BorderStyle, BoxDecorationBreak, BreakInside, BreakValue, ClearValue,
        ColumnFill, ColumnSpan, ComputedStyle, Direction, Display, FlexDirectionStyle,
        FlexWrapStyle, FloatValue, FontOpticalSizing, FootnoteDisplay, FootnotePolicy,
        HangingPunctuation, Hyphens, JustifyContentStyle, LineBreak, LogicalEdges, MarginTrim,
        ObjectFit, PhysicalEdges, PositionValue, PseudoStyles, RubyAlign, RubyMerge, RubyOverhang,
        RubyPosition, StyledTree, TextAlign, TextAlignLast, TextAutospace, TextCombineUpright,
        TextDecorationStyle, TextEmphasisPosition, TextOrientation, TextSpacingTrim,
        TextUnderlinePosition, TextWrap, UnicodeBidi, WritingMode,
    },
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
        let mut winning_rules: HashMap<usize, IndexedSelector<'a>> = HashMap::new();
        let mut visit = |candidates: &[IndexedSelector<'a>]| {
            for &item in candidates {
                let rule_key = item.rule as *const StyleRule as usize;
                if let Some(existing) = winning_rules.get(&rule_key)
                    && existing.sel.specificity >= item.sel.specificity
                {
                    continue;
                }
                if matches_selector_with_index(dom, sib_index, node_id, item.sel) {
                    winning_rules.insert(rule_key, item);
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

        // Keep the last normal and last important declaration per name in each rule.
        // The font shorthand needs earlier candidates until variable substitution
        // and grammar validation. They count against the same per-element limit.
        let mut rules: Vec<IndexedSelector<'a>> = winning_rules.into_values().collect();
        rules.sort_by_key(|r| (r.is_ua, r.rule.source_order));
        for item in rules {
            let mut last_idx_by_key: HashMap<(&str, bool), usize> = HashMap::new();
            for (idx, decl) in item.rule.declarations.iter().enumerate() {
                last_idx_by_key.insert((decl.name.as_str(), decl.important), idx);
            }
            for (idx, decl) in item.rule.declarations.iter().enumerate() {
                if decl.name != "font"
                    && last_idx_by_key.get(&(decl.name.as_str(), decl.important)) != Some(&idx)
                {
                    continue;
                }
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

struct SelectorIndex<'a> {
    normal: RuleBucket<'a>,
    before: RuleBucket<'a>,
    after: RuleBucket<'a>,
    footnote_call: RuleBucket<'a>,
    footnote_marker: RuleBucket<'a>,
    first_letter: RuleBucket<'a>,
    first_line: RuleBucket<'a>,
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
            author_layer_len: author.layer_order.len(),
            author_rule_len: author.style_rules.len(),
        };
        for rule in &ua.style_rules {
            for sel in &rule.selectors.0 {
                idx.insert(IndexedSelector {
                    rule,
                    sel,
                    is_ua: true,
                    normal_layer_rank: 0,
                    important_layer_rank: 0,
                });
            }
        }
        for rule in &author.style_rules {
            let normal_layer_rank = layer_rank(author, rule.layer.as_deref(), false);
            let important_layer_rank = layer_rank(author, rule.layer.as_deref(), true);
            for sel in &rule.selectors.0 {
                idx.insert(IndexedSelector {
                    rule,
                    sel,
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
            let style = resolve_element_style(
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
        bucket.collect_into(dom, sib_index, node_id, &mut matched);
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
    let mut winners: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    let mut custom_bytes: usize = style
        .custom_properties
        .iter()
        .map(|(k, v)| k.len() + v.len())
        .sum();

    // Collapse to winning declaration per property name in ascending cascade priority order.
    for m in matched {
        if m.decl.name.starts_with("--") {
            if is_reserved_internal_custom_prop(&m.decl.name) {
                continue;
            }
            if m.decl.value.len() > MAX_CUSTOM_PROP_VALUE_BYTES {
                continue;
            }
            let entry_bytes = m.decl.name.len() + m.decl.value.len();
            if let Some(prev) = style.custom_properties.get(&m.decl.name) {
                let prev_bytes = m.decl.name.len() + prev.len();
                let next_total = custom_bytes
                    .saturating_sub(prev_bytes)
                    .saturating_add(entry_bytes);
                if next_total <= MAX_TOTAL_CUSTOM_PROP_BYTES {
                    custom_bytes = next_total;
                    style
                        .custom_properties
                        .insert(m.decl.name.clone(), m.decl.value.clone());
                }
            } else if style.custom_properties.len() < MAX_CUSTOM_PROPS_PER_ELEMENT
                && custom_bytes.saturating_add(entry_bytes) <= MAX_TOTAL_CUSTOM_PROP_BYTES
            {
                custom_bytes += entry_bytes;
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
            let value = resolve_vars(&m.decl.value, &style.custom_properties);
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
        let resolved = resolve_vars(raw_fs, &style.custom_properties);
        if let Some(pt) =
            resolve_font_size_pt(&resolved, parent_style.font_size_pt, root_font_size_pt)
            && pt.is_finite()
            && pt > 0.0
        {
            style.font_size_pt = pt.clamp(0.5, 1000.0);
            if is_author {
                style.custom_properties.insert(
                    "--sorane-local-font-size-explicit".to_owned(),
                    "1".to_owned(),
                );
            }
        }
    }
    if let Some(&(raw_wm, _)) = winners.get("writing-mode") {
        let resolved = resolve_vars(raw_wm, &style.custom_properties);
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
    let mut last_mb_pos: HashMap<&str, usize> = HashMap::new();
    for (idx, m) in matched.iter().enumerate() {
        if is_margin(&m.decl.name) || is_border(&m.decl.name) {
            last_mb_pos.insert(m.decl.name.as_str(), idx);
        }
    }
    for (idx, m) in matched.iter().enumerate() {
        if (is_margin(&m.decl.name) || is_border(&m.decl.name))
            && last_mb_pos.get(m.decl.name.as_str()) == Some(&idx)
        {
            let val = resolve_vars(&m.decl.value, &style.custom_properties);
            apply_property(&mut style, &m.decl.name, &val, wm, fs, root_font_size_pt);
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
            let val = resolve_vars(raw_val, &style.custom_properties);
            apply_property(&mut style, name, &val, wm, fs, root_font_size_pt);
        } else {
            deferred_longhands.push((name, raw_val));
        }
    }
    for (name, raw_val) in deferred_longhands {
        let val = resolve_vars(raw_val, &style.custom_properties);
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
            | "columns"
    )
}

pub(super) fn resolve_font_size_pt(raw: &str, parent_pt: f32, root_pt: f32) -> Option<f32> {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "xx-small" => Some(7.0),
        "x-small" => Some(8.0),
        "small" => Some(10.0),
        "medium" => Some(12.0),
        "large" => Some(14.0),
        "x-large" => Some(18.0),
        "xx-large" => Some(24.0),
        "smaller" => Some(parent_pt * 0.833),
        "larger" => Some(parent_pt * 1.2),
        _ => eval_math_length_pt(&t, parent_pt, root_pt)
            .or_else(|| parse_length_percentage(&t)?.to_pt(parent_pt, root_pt, Some(parent_pt))),
    }
}

fn parse_length_or_math(raw: &str, fs: f32, root_fs: f32) -> Option<LengthPercentage> {
    parse_length_percentage(raw)
        .or_else(|| eval_math_length_pt(raw, fs, root_fs).map(LengthPercentage::Pt))
}

fn parse_writing_mode(raw: &str, fallback: WritingMode) -> WritingMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "horizontal-tb" => WritingMode::HorizontalTb,
        "vertical-rl" => WritingMode::VerticalRl,
        "vertical-lr" => WritingMode::VerticalLr,
        _ => fallback,
    }
}

fn map_physical_edges_to_logical<T: Copy>(
    wm: WritingMode,
    phys: PhysicalEdges<T>,
) -> LogicalEdges<T> {
    match wm {
        WritingMode::HorizontalTb => LogicalEdges {
            block_start: phys.top,
            block_end: phys.bottom,
            inline_start: phys.left,
            inline_end: phys.right,
        },
        WritingMode::VerticalRl => LogicalEdges {
            block_start: phys.right,
            block_end: phys.left,
            inline_start: phys.top,
            inline_end: phys.bottom,
        },
        WritingMode::VerticalLr => LogicalEdges {
            block_start: phys.left,
            block_end: phys.right,
            inline_start: phys.top,
            inline_end: phys.bottom,
        },
    }
}

fn set_physical_edge<T: Copy>(wm: WritingMode, edges: &mut LogicalEdges<T>, side: &str, val: T) {
    match (wm, side) {
        (WritingMode::HorizontalTb, "top")
        | (WritingMode::VerticalRl, "right")
        | (WritingMode::VerticalLr, "left") => edges.block_start = val,
        (WritingMode::HorizontalTb, "bottom")
        | (WritingMode::VerticalRl, "left")
        | (WritingMode::VerticalLr, "right") => edges.block_end = val,
        (WritingMode::HorizontalTb, "left")
        | (WritingMode::VerticalRl | WritingMode::VerticalLr, "top") => edges.inline_start = val,
        (WritingMode::HorizontalTb, "right")
        | (WritingMode::VerticalRl | WritingMode::VerticalLr, "bottom") => edges.inline_end = val,
        _ => {}
    }
}

pub(super) fn parse_border_width_pt(raw: &str, fs: f32, root_fs: f32) -> Option<f32> {
    for tok in raw.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "none" | "hidden" => return Some(0.0),
            "thin" => return Some(0.75),
            "medium" => return Some(1.5),
            "thick" => return Some(2.25),
            _ => {
                if let Some(pt) =
                    parse_length_percentage(&lower).and_then(|l| l.to_pt(fs, root_fs, None))
                {
                    return Some(pt);
                }
            }
        }
    }
    None
}

fn parse_break_value(raw: &str) -> BreakValue {
    match raw.trim().to_ascii_lowercase().as_str() {
        "page" | "always" => BreakValue::Page,
        "right" => BreakValue::Right,
        "left" => BreakValue::Left,
        "recto" => BreakValue::Recto,
        "verso" => BreakValue::Verso,
        "column" => BreakValue::Column,
        "avoid" | "avoid-page" | "avoid-column" => BreakValue::Avoid,
        _ => BreakValue::Auto,
    }
}

fn apply_property(
    style: &mut ComputedStyle,
    name: &str,
    val: &str,
    wm: WritingMode,
    fs: f32,
    root_fs: f32,
) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return;
    }
    match name {
        "display" => {
            style.display = match trimmed.to_ascii_lowercase().as_str() {
                "block" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "list-item" => Display::ListItem,
                "table" => Display::Table,
                "table-header-group" => Display::TableHeaderGroup,
                "table-row-group" => Display::TableRowGroup,
                "table-footer-group" => Display::TableFooterGroup,
                "table-row" => Display::TableRow,
                "table-cell" => Display::TableCell,
                "table-caption" => Display::TableCaption,
                "table-column-group" | "table-column" => Display::Inline,
                "flex" | "inline-flex" => Display::Flex,
                "grid" | "inline-grid" => Display::Grid,
                "ruby" => Display::Ruby,
                "ruby-base" => Display::RubyBase,
                "ruby-text" => Display::RubyText,
                "none" => Display::None,
                _ => style.display,
            };
        }
        "caption-side" => {
            let side = match trimmed.to_ascii_lowercase().as_str() {
                "bottom" | "block-end" => "bottom",
                _ => "top",
            };
            style
                .custom_properties
                .insert("--sorane-caption-side".to_owned(), side.to_owned());
        }
        "table-layout" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "fixed" => "fixed",
                _ => "auto",
            };
            style
                .custom_properties
                .insert("--sorane-table-layout".to_owned(), val.to_owned());
        }
        "border-collapse" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "collapse" => "collapse",
                _ => "separate",
            };
            style
                .custom_properties
                .insert("--sorane-border-collapse".to_owned(), val.to_owned());
        }
        "border-spacing" => {
            let mut vals = Vec::with_capacity(2);
            for tok in trimmed.split_ascii_whitespace().take(2) {
                if let Some(pt) =
                    parse_length_or_math(tok, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
                    && pt.is_finite()
                {
                    vals.push(pt.clamp(0.0, 72.0));
                }
            }
            if let Some(&h) = vals.first() {
                let v = vals.get(1).copied().unwrap_or(h);
                style.custom_properties.insert(
                    "--sorane-border-spacing".to_owned(),
                    format!("{h:.3} {v:.3}"),
                );
            }
        }
        "vertical-align" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "top" | "text-top" => Some("top"),
                "middle" => Some("middle"),
                "bottom" | "text-bottom" => Some("bottom"),
                "baseline" => Some("baseline"),
                _ => None,
            };
            if let Some(v) = val {
                style
                    .custom_properties
                    .insert("--sorane-local-vertical-align".to_owned(), v.to_owned());
            }
        }
        "text-transform" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "uppercase" => Some("uppercase"),
                "lowercase" => Some("lowercase"),
                "capitalize" => Some("capitalize"),
                "full-width" => Some("full-width"),
                "none" => Some("none"),
                _ => None,
            };
            if let Some(v) = val {
                style
                    .custom_properties
                    .insert("--sorane-text-transform".to_owned(), v.to_owned());
            }
        }
        "visibility" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "hidden" => Some("hidden"),
                "collapse" => Some("collapse"),
                "visible" => Some("visible"),
                _ => None,
            };
            if let Some(v) = val {
                style
                    .custom_properties
                    .insert("--sorane-visibility".to_owned(), v.to_owned());
            }
        }
        "aspect-ratio" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "auto" {
                style.custom_properties.remove("--sorane-aspect-ratio");
            } else {
                let cleaned = lower
                    .split_ascii_whitespace()
                    .filter(|t| *t != "auto")
                    .collect::<Vec<_>>()
                    .join(" ");
                let parsed = if let Some((w_s, h_s)) = cleaned.split_once('/') {
                    match (w_s.trim().parse::<f32>(), h_s.trim().parse::<f32>()) {
                        (Ok(w), Ok(h)) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => {
                            Some(w / h)
                        }
                        _ => None,
                    }
                } else {
                    cleaned
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                };
                if let Some(r) = parsed {
                    let clamped = r.clamp(0.01, 100.0);
                    style
                        .custom_properties
                        .insert("--sorane-aspect-ratio".to_owned(), format!("{clamped:.6}"));
                }
            }
        }
        "quotes" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" {
                style
                    .custom_properties
                    .insert("--sorane-quotes".to_owned(), "none".to_owned());
            } else if lower == "auto" {
                style
                    .custom_properties
                    .insert("--sorane-quotes".to_owned(), "auto".to_owned());
            } else {
                let mut parser = cssparser::Parser::new(trimmed);
                let mut strings = Vec::new();
                while !parser.is_exhausted() && strings.len() < 32 {
                    match parser.next() {
                        Ok(cssparser::Token::QuotedString(s)) => strings.push(s.to_string()),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                if strings.len() >= 2 && strings.len().is_multiple_of(2) {
                    let pairs: Vec<(String, String)> = strings
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| (c[0].clone(), c[1].clone()))
                        .collect();
                    if let Ok(json) = serde_json::to_string(&pairs) {
                        style
                            .custom_properties
                            .insert("--sorane-quotes".to_owned(), json);
                    }
                }
            }
        }
        "text-orientation" => {
            style.text_orientation = match trimmed.to_ascii_lowercase().as_str() {
                "upright" => TextOrientation::Upright,
                "sideways" => TextOrientation::Sideways,
                _ => TextOrientation::Mixed,
            };
        }
        "text-combine-upright" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut parts = lower.split_ascii_whitespace();
            style.text_combine_upright = match (parts.next(), parts.next(), parts.next()) {
                (Some("all"), None, None) => TextCombineUpright::All,
                (Some("none"), None, None) => TextCombineUpright::None,
                (Some("digits"), limit, None) => match limit.unwrap_or("2").parse::<u8>() {
                    Ok(n @ 2..=4) => TextCombineUpright::Digits(n),
                    _ => style.text_combine_upright,
                },
                _ => style.text_combine_upright,
            };
        }
        "text-emphasis" | "-webkit-text-emphasis" => {
            let mut style_parts: Vec<&str> = Vec::new();
            let mut found_color: Option<&str> = None;
            for tok in split_css_top_level_tokens(trimmed) {
                let lower = tok.to_ascii_lowercase();
                let is_style_kw = matches!(
                    lower.as_str(),
                    "none"
                        | "filled"
                        | "open"
                        | "dot"
                        | "circle"
                        | "double-circle"
                        | "triangle"
                        | "sesame"
                ) || tok.starts_with('"')
                    || tok.starts_with('\'');
                if is_style_kw {
                    style_parts.push(tok);
                } else if crate::inline::parse_css_paint_color(tok).is_some()
                    || lower == "currentcolor"
                {
                    found_color = Some(tok);
                } else {
                    style_parts.push(tok);
                }
            }
            if !style_parts.is_empty() {
                style.text_emphasis = Some(style_parts.join(" "));
            }
            if let Some(c) = found_color {
                if c.eq_ignore_ascii_case("currentcolor") {
                    style
                        .custom_properties
                        .remove("--sorane-text-emphasis-color");
                } else {
                    style
                        .custom_properties
                        .insert("--sorane-text-emphasis-color".to_owned(), c.to_owned());
                }
            }
        }
        "text-emphasis-style" | "-webkit-text-emphasis-style" => {
            style.text_emphasis = Some(trimmed.to_owned());
        }
        "text-emphasis-color" | "-webkit-text-emphasis-color" => {
            if trimmed.eq_ignore_ascii_case("currentcolor") {
                style
                    .custom_properties
                    .remove("--sorane-text-emphasis-color");
            } else if crate::inline::parse_css_paint_color(trimmed).is_some() {
                style.custom_properties.insert(
                    "--sorane-text-emphasis-color".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "text-emphasis-position" | "-webkit-text-emphasis-position" => {
            if let Some(pos) = TextEmphasisPosition::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-text-emphasis-position".to_owned(),
                    pos.css_name().to_owned(),
                );
            }
        }
        "text-spacing-trim" => match trimmed.to_ascii_lowercase().as_str() {
            "space-all" => {
                style.text_spacing_trim = TextSpacingTrim::SpaceAll;
                style.space_all = true;
            }
            "space-first" => {
                style.text_spacing_trim = TextSpacingTrim::SpaceFirst;
                style.space_all = false;
            }
            "trim-start" => {
                style.text_spacing_trim = TextSpacingTrim::TrimStart;
                style.space_all = false;
            }
            "trim-all" => {
                style.text_spacing_trim = TextSpacingTrim::TrimAll;
                style.space_all = false;
            }
            "normal" => {
                style.text_spacing_trim = TextSpacingTrim::Normal;
                style.space_all = false;
            }
            _ => {}
        },
        "text-autospace" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut has_alpha = false;
            let mut has_numeric = false;
            let mut matched = false;
            for tok in lower.split_ascii_whitespace() {
                match tok {
                    "normal" => {
                        style.text_autospace = TextAutospace::Normal;
                        matched = true;
                        has_alpha = false;
                        has_numeric = false;
                        break;
                    }
                    "no-autospace" => {
                        style.text_autospace = TextAutospace::NoAutospace;
                        matched = true;
                        has_alpha = false;
                        has_numeric = false;
                        break;
                    }
                    "ideograph-alpha" => {
                        has_alpha = true;
                        matched = true;
                    }
                    "ideograph-numeric" => {
                        has_numeric = true;
                        matched = true;
                    }
                    _ => {}
                }
            }
            if matched && (has_alpha || has_numeric) {
                style.text_autospace = match (has_alpha, has_numeric) {
                    (true, true) => TextAutospace::Normal,
                    (true, false) => TextAutospace::IdeographAlpha,
                    (false, true) => TextAutospace::IdeographNumeric,
                    (false, false) => style.text_autospace,
                };
            }
        }
        "text-wrap" | "text-wrap-style" => {
            style.text_wrap = match trimmed.to_ascii_lowercase().as_str() {
                "pretty" => TextWrap::Pretty,
                "balance" => TextWrap::Balance,
                "nowrap" => TextWrap::NoWrap,
                "wrap" | "auto" | "stable" => TextWrap::Wrap,
                _ => style.text_wrap,
            };
        }
        "line-break" => {
            style.line_break = match trimmed.to_ascii_lowercase().as_str() {
                "loose" => LineBreak::Loose,
                "normal" => LineBreak::Normal,
                "strict" => LineBreak::Strict,
                "anywhere" => LineBreak::Anywhere,
                _ => LineBreak::Auto,
            };
        }
        "hyphens" => {
            style.hyphens = match trimmed.to_ascii_lowercase().as_str() {
                "none" => Hyphens::None,
                "auto" => Hyphens::Auto,
                "manual" => Hyphens::Manual,
                _ => style.hyphens,
            };
        }
        "hanging-punctuation" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut has_first = false;
            let mut has_last = false;
            let mut has_allow_end = false;
            let mut has_force_end = false;
            for tok in lower.split_ascii_whitespace() {
                match tok {
                    "none" => {
                        has_first = false;
                        has_last = false;
                        has_allow_end = false;
                        has_force_end = false;
                    }
                    "first" => has_first = true,
                    "last" => has_last = true,
                    "allow-end" => has_allow_end = true,
                    "force-end" => has_force_end = true,
                    _ => {}
                }
            }
            style.hanging_punctuation = match (has_first, has_force_end, has_allow_end, has_last) {
                (true, true, _, _) => HangingPunctuation::FirstForceEnd,
                (true, false, true, _) => HangingPunctuation::FirstAllowEnd,
                (true, false, false, true) => HangingPunctuation::FirstLast,
                (true, false, false, false) => HangingPunctuation::First,
                (false, true, _, _) => HangingPunctuation::ForceEnd,
                (false, false, true, _) => HangingPunctuation::AllowEnd,
                (false, false, false, true) => HangingPunctuation::Last,
                (false, false, false, false) => HangingPunctuation::None,
            };
        }
        "ruby-position" => {
            style.ruby_position = match trimmed.to_ascii_lowercase().as_str() {
                "under" => RubyPosition::Under,
                _ => RubyPosition::Over,
            };
        }
        "ruby-align" => {
            style.ruby_align = match trimmed.to_ascii_lowercase().as_str() {
                "start" => RubyAlign::Start,
                "center" => RubyAlign::Center,
                "space-between" => RubyAlign::SpaceBetween,
                _ => RubyAlign::SpaceAround,
            };
        }
        "ruby-overhang" => {
            if let Some(mode) = RubyOverhang::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-ruby-overhang".to_owned(),
                    mode.css_name().to_owned(),
                );
            }
        }
        "ruby-merge" => {
            if let Some(mode) = RubyMerge::parse_css(trimmed) {
                style
                    .custom_properties
                    .insert("--sorane-ruby-merge".to_owned(), mode.css_name().to_owned());
            }
        }
        "font-weight" => {
            let lower = trimmed.to_ascii_lowercase();
            style.font_weight = match lower.as_str() {
                "normal" => 400,
                "bold" => 700,
                _ => lower.parse::<u16>().unwrap_or(style.font_weight),
            };
        }
        "font-style" => style.font_style = trimmed.to_ascii_lowercase(),
        "font-family" => style.font_family = Some(trimmed.to_owned()),
        "font-feature-settings" => {
            style.font_feature_settings = parse_font_feature_settings(trimmed);
        }
        "font-variation-settings" => {
            style.font_variation_settings = parse_font_variation_settings(trimmed);
        }
        "font-optical-sizing" => {
            style.font_optical_sizing = match trimmed.to_ascii_lowercase().as_str() {
                "none" => FontOpticalSizing::None,
                _ => FontOpticalSizing::Auto,
            };
        }
        "direction" => {
            style.direction = match trimmed.to_ascii_lowercase().as_str() {
                "rtl" => Direction::Rtl,
                _ => Direction::Ltr,
            };
        }
        "unicode-bidi" => {
            style.unicode_bidi = match trimmed.to_ascii_lowercase().as_str() {
                "embed" => UnicodeBidi::Embed,
                "isolate" => UnicodeBidi::Isolate,
                "bidi-override" => UnicodeBidi::BidiOverride,
                "isolate-override" => UnicodeBidi::IsolateOverride,
                "plaintext" => UnicodeBidi::Plaintext,
                _ => UnicodeBidi::Normal,
            };
        }
        "font-variant" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "normal" {
                style.font_variant_features.clear();
            } else {
                apply_font_variant_tokens(&mut style.font_variant_features, &lower, None);
            }
        }
        "font-variant-ligatures" => {
            const TAGS: &[[u8; 4]] = &[*b"liga", *b"clig", *b"dlig", *b"hlig", *b"calt"];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-numeric" => {
            const TAGS: &[[u8; 4]] = &[
                *b"lnum", *b"onum", *b"pnum", *b"tnum", *b"frac", *b"afrc", *b"ordn", *b"zero",
            ];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-east-asian" => {
            const TAGS: &[[u8; 4]] = &[
                *b"jp78", *b"jp83", *b"jp90", *b"jp04", *b"smpl", *b"trad", *b"fwid", *b"pwid",
                *b"ruby",
            ];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-caps" => {
            const TAGS: &[[u8; 4]] = &[*b"smcp", *b"c2sc", *b"pcap", *b"c2pc", *b"unic", *b"titl"];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "line-height" => style.line_height = Some(trimmed.to_owned()),
        "text-align" => {
            style.text_align = match trimmed.to_ascii_lowercase().as_str() {
                "start" => TextAlign::Start,
                "end" => TextAlign::End,
                "left" => TextAlign::Left,
                "right" => TextAlign::Right,
                "center" => TextAlign::Center,
                "justify" => TextAlign::Justify,
                _ => style.text_align,
            };
        }
        "text-align-last" => {
            style.text_align_last = match trimmed.to_ascii_lowercase().as_str() {
                "start" => TextAlignLast::Start,
                "end" => TextAlignLast::End,
                "left" => TextAlignLast::Left,
                "right" => TextAlignLast::Right,
                "center" => TextAlignLast::Center,
                "justify" => TextAlignLast::Justify,
                _ => TextAlignLast::Auto,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            let mut underline = false;
            let mut line_through = false;
            let mut reset = false;
            let is_shorthand = name == "text-decoration";
            let mut found_style: Option<TextDecorationStyle> = None;
            let mut found_color: Option<&str> = None;
            for tok in split_css_top_level_tokens(trimmed) {
                let lower = tok.to_ascii_lowercase();
                match lower.as_str() {
                    "none" => {
                        reset = true;
                        underline = false;
                        line_through = false;
                    }
                    "underline" => underline = true,
                    "line-through" => line_through = true,
                    _ if is_shorthand => {
                        if let Some(ds) = TextDecorationStyle::parse_css(tok) {
                            found_style = Some(ds);
                        } else if lower == "currentcolor"
                            || crate::inline::parse_css_paint_color(tok).is_some()
                        {
                            found_color = Some(tok);
                        }
                    }
                    _ => {}
                }
            }
            if reset {
                style.text_decoration_underline = false;
                style.text_decoration_line_through = false;
                if is_shorthand {
                    style
                        .custom_properties
                        .remove("--sorane-local-text-decoration-style");
                    style
                        .custom_properties
                        .remove("--sorane-local-text-decoration-color");
                }
            } else {
                if underline {
                    style.text_decoration_underline = true;
                }
                if line_through {
                    style.text_decoration_line_through = true;
                }
                if let Some(ds) = found_style {
                    style.custom_properties.insert(
                        "--sorane-local-text-decoration-style".to_owned(),
                        ds.css_name().to_owned(),
                    );
                }
                if let Some(c) = found_color {
                    if c.eq_ignore_ascii_case("currentcolor") {
                        style
                            .custom_properties
                            .remove("--sorane-local-text-decoration-color");
                    } else {
                        style.custom_properties.insert(
                            "--sorane-local-text-decoration-color".to_owned(),
                            c.to_owned(),
                        );
                    }
                }
            }
        }
        "text-decoration-style" => {
            if let Some(ds) = TextDecorationStyle::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-local-text-decoration-style".to_owned(),
                    ds.css_name().to_owned(),
                );
            }
        }
        "text-decoration-color" => {
            if trimmed.eq_ignore_ascii_case("currentcolor") {
                style
                    .custom_properties
                    .remove("--sorane-local-text-decoration-color");
            } else if crate::inline::parse_css_paint_color(trimmed).is_some() {
                style.custom_properties.insert(
                    "--sorane-local-text-decoration-color".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "text-underline-position" => {
            if let Some(pos) = TextUnderlinePosition::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-text-underline-position".to_owned(),
                    pos.css_name().to_owned(),
                );
            }
        }
        "text-underline-offset" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                style.text_underline_offset_pt = None;
            } else if let Some(pt) =
                parse_length_percentage(trimmed).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let lo = -(fs.abs() * 0.5);
                let hi = (fs.abs() * 2.0).max(lo);
                style.text_underline_offset_pt = Some(pt.clamp(lo, hi));
            }
        }
        "text-decoration-thickness" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "auto" | "from-font") {
                style.text_decoration_thickness_pt = None;
            } else if let Some(pt) =
                parse_length_percentage(trimmed).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let hi = (fs.abs() * 0.5).max(0.1);
                style.text_decoration_thickness_pt = Some(pt.clamp(0.1, hi));
            }
        }
        "margin-trim" => {
            style.margin_trim = match trimmed.to_ascii_lowercase().as_str() {
                "block" => MarginTrim::Block,
                "block-start" => MarginTrim::BlockStart,
                "block-end" => MarginTrim::BlockEnd,
                _ => MarginTrim::None,
            };
        }
        "text-indent" => style.text_indent = parse_length_or_math(trimmed, fs, root_fs),
        "letter-spacing" => {
            if trimmed.eq_ignore_ascii_case("normal") {
                style.letter_spacing_pt = 0.0;
            } else if let Some(pt) =
                parse_length_or_math(trimmed, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let lo = -(fs.abs() * 0.25);
                let hi = (fs.abs() * 2.0).max(lo);
                style.letter_spacing_pt = pt.clamp(lo, hi);
            }
        }
        "white-space" => style.white_space = trimmed.to_ascii_lowercase(),
        "object-fit" => {
            style.object_fit = match trimmed.to_ascii_lowercase().as_str() {
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ => ObjectFit::Fill,
            };
        }
        "object-position" => {
            if !trimmed.is_empty() {
                style.custom_properties.insert(
                    "--sorane-local-object-position".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "opacity" => {
            let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
                pct.trim().parse::<f32>().ok().map(|p| p / 100.0)
            } else {
                trimmed.parse::<f32>().ok()
            };
            if let Some(v) = parsed.filter(|v| v.is_finite()) {
                let clamped = v.clamp(0.0, 1.0);
                style
                    .custom_properties
                    .insert("--sorane-local-opacity".to_owned(), format!("{clamped:.4}"));
            }
        }
        "z-index" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                style.custom_properties.remove("--sorane-local-z-index");
            } else if let Ok(z) = trimmed.parse::<i32>() {
                style
                    .custom_properties
                    .insert("--sorane-local-z-index".to_owned(), z.to_string());
            }
        }
        "line-grid" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "create" => {
                    style
                        .custom_properties
                        .insert("--sorane-local-line-grid".to_owned(), "create".to_owned());
                }
                "match-parent" => {
                    style.custom_properties.remove("--sorane-local-line-grid");
                }
                _ => {}
            }
        }
        "line-snap" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "none" | "baseline" | "contain") {
                style
                    .custom_properties
                    .insert("--sorane-line-snap".to_owned(), lower);
            }
        }
        "overflow" => {
            let first = trimmed
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match first.as_str() {
                "hidden" | "clip" => {
                    style
                        .custom_properties
                        .insert("--sorane-local-overflow".to_owned(), first);
                }
                "visible" | "auto" | "scroll" => {
                    style.custom_properties.remove("--sorane-local-overflow");
                }
                _ => {}
            }
        }
        "word-spacing" => {
            if trimmed.eq_ignore_ascii_case("normal") {
                style.custom_properties.remove("--sorane-word-spacing-pt");
            } else if let Some(pt) = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .filter(|v| v.is_finite())
            {
                let clamped = pt.clamp(-fs, fs * 6.0);
                style.custom_properties.insert(
                    "--sorane-word-spacing-pt".to_owned(),
                    format!("{clamped:.4}"),
                );
            }
        }
        "box-shadow" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style.custom_properties.remove("--sorane-local-box-shadow");
            } else if !trimmed.is_empty() {
                style
                    .custom_properties
                    .insert("--sorane-local-box-shadow".to_owned(), trimmed.to_owned());
            }
        }
        "transform" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style.custom_properties.remove("--sorane-local-transform");
            } else if !trimmed.is_empty() {
                style
                    .custom_properties
                    .insert("--sorane-local-transform".to_owned(), trimmed.to_owned());
            }
        }
        "transform-origin" => {
            if !trimmed.is_empty() {
                style.custom_properties.insert(
                    "--sorane-local-transform-origin".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "bookmark-level" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" {
                style.custom_properties.insert(
                    "--sorane-local-bookmark-level".to_owned(),
                    "none".to_owned(),
                );
            } else if let Ok(lvl) = lower.parse::<u8>()
                && (1..=6).contains(&lvl)
            {
                style
                    .custom_properties
                    .insert("--sorane-local-bookmark-level".to_owned(), lvl.to_string());
            }
        }
        "bookmark-label" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style
                    .custom_properties
                    .remove("--sorane-local-bookmark-label");
            } else if !trimmed.is_empty() {
                style.custom_properties.insert(
                    "--sorane-local-bookmark-label".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "bookmark-state" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "open" | "closed") {
                style
                    .custom_properties
                    .insert("--sorane-local-bookmark-state".to_owned(), lower);
            }
        }
        "list-style-position" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "inside" | "outside") {
                style
                    .custom_properties
                    .insert("--sorane-list-style-position".to_owned(), lower);
            }
        }
        "column-width" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                style
                    .custom_properties
                    .remove("--sorane-local-column-width-pt");
            } else if let Some(pt) = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .filter(|v| v.is_finite() && *v >= 24.0)
            {
                style.custom_properties.insert(
                    "--sorane-local-column-width-pt".to_owned(),
                    format!("{pt:.4}"),
                );
            }
        }
        "mix-blend-mode" => {
            if let Some(bm) = super::types::BlendMode::parse_css(trimmed) {
                if bm == super::types::BlendMode::Normal {
                    style
                        .custom_properties
                        .remove("--sorane-local-mix-blend-mode");
                } else {
                    style.custom_properties.insert(
                        "--sorane-local-mix-blend-mode".to_owned(),
                        trimmed.to_ascii_lowercase(),
                    );
                }
            }
        }
        "clip-path" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style.custom_properties.remove("--sorane-local-clip-path");
            } else if !trimmed.is_empty() {
                style
                    .custom_properties
                    .insert("--sorane-local-clip-path".to_owned(), trimmed.to_owned());
            }
        }
        "text-shadow" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style.custom_properties.remove("--sorane-text-shadow");
            } else if !trimmed.is_empty() {
                style
                    .custom_properties
                    .insert("--sorane-text-shadow".to_owned(), trimmed.to_owned());
            }
        }
        "color" => style.color = Some(trimmed.to_owned()),

        // Logical & physical sizing normalized to logical axes using resolved `wm`
        "inline-size" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.inline_size = v;
            }
        }
        "block-size" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.block_size = v;
            }
        }
        "width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.block_size = v;
                } else {
                    style.inline_size = v;
                }
            }
        }
        "height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.inline_size = v;
                } else {
                    style.block_size = v;
                }
            }
        }
        "min-inline-size" => style.min_inline_size = parse_length_or_math(trimmed, fs, root_fs),
        "max-inline-size" => style.max_inline_size = parse_length_or_math(trimmed, fs, root_fs),
        "min-block-size" => style.min_block_size = parse_length_or_math(trimmed, fs, root_fs),
        "max-block-size" => style.max_block_size = parse_length_or_math(trimmed, fs, root_fs),
        "min-width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.min_block_size = Some(v);
                } else {
                    style.min_inline_size = Some(v);
                }
            }
        }
        "max-width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.max_block_size = Some(v);
                } else {
                    style.max_inline_size = Some(v);
                }
            }
        }
        "min-height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.min_inline_size = Some(v);
                } else {
                    style.min_block_size = Some(v);
                }
            }
        }
        "max-height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.max_inline_size = Some(v);
                } else {
                    style.max_block_size = Some(v);
                }
            }
        }

        // Logical & physical margins
        "margin" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.margin = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: t,
                        right: r,
                        bottom: b,
                        left: l,
                    },
                );
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin = LogicalEdges::uniform(v);
            }
        }
        "margin-block" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.margin.block_start = s;
                style.margin.block_end = e;
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_start = v;
                style.margin.block_end = v;
            }
        }
        "margin-inline" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.margin.inline_start = s;
                style.margin.inline_end = e;
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_start = v;
                style.margin.inline_end = v;
            }
        }
        "margin-block-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_start = v;
            }
        }
        "margin-block-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_end = v;
            }
        }
        "margin-inline-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_start = v;
            }
        }
        "margin-inline-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_end = v;
            }
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.margin, &name["margin-".len()..], v);
            }
        }

        // Logical & physical padding
        "padding" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.padding = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: t,
                        right: r,
                        bottom: b,
                        left: l,
                    },
                );
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding = LogicalEdges::uniform(v);
            }
        }
        "padding-block" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.padding.block_start = s;
                style.padding.block_end = e;
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_start = v;
                style.padding.block_end = v;
            }
        }
        "padding-inline" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.padding.inline_start = s;
                style.padding.inline_end = e;
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_start = v;
                style.padding.inline_end = v;
            }
        }
        "padding-block-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_start = v;
            }
        }
        "padding-block-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_end = v;
            }
        }
        "padding-inline-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_start = v;
            }
        }
        "padding-inline-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_end = v;
            }
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.padding, &name["padding-".len()..], v);
            }
        }

        // Border widths, style, radius, and colors
        "border" => {
            mark_explicit_border(style);
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_style(style, side, bs);
                }
                if bs == BorderStyle::None {
                    style.border_width = LogicalEdges::uniform(0.0);
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width = LogicalEdges::uniform(pt);
            }
            if let Some(col) = extract_color_token(trimmed) {
                style.border_color = Some(col.clone());
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_color(style, side, &col);
                }
            }
        }
        "border-style" => {
            mark_explicit_border(style);
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_style(style, side, bs);
                }
                if bs == BorderStyle::None {
                    style.border_width = LogicalEdges::uniform(0.0);
                }
            }
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..name.len() - "-style".len()];
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, side, bs);
                if bs == BorderStyle::None {
                    set_physical_edge(wm, &mut style.border_width, side, 0.0);
                }
            }
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..name.len() - "-width".len()];
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.border_width, side, pt);
            }
        }
        "overflow-wrap" | "word-wrap" => {
            let lower = trimmed.to_ascii_lowercase();
            let norm = match lower.as_str() {
                "anywhere" => Some("anywhere"),
                "break-word" => Some("break-word"),
                "normal" => Some("normal"),
                _ => None,
            };
            if let Some(v) = norm {
                style
                    .custom_properties
                    .insert("--sorane-overflow-wrap".to_owned(), v.to_owned());
            }
        }
        "word-break" => {
            let lower = trimmed.to_ascii_lowercase();
            let norm = match lower.as_str() {
                "break-all" | "break-word" => Some("break-word"),
                "normal" | "keep-all" => Some("normal"),
                _ => None,
            };
            if let Some(v) = norm {
                style
                    .custom_properties
                    .insert("--sorane-overflow-wrap".to_owned(), v.to_owned());
            }
        }
        "border-radius" => {
            let vals: Vec<f32> = trimmed
                .split('/')
                .next()
                .unwrap_or("")
                .split_ascii_whitespace()
                .filter_map(|t| parse_length_percentage(t)?.to_pt(fs, root_fs, None))
                .map(|v| v.max(0.0))
                .collect();
            let radii = match vals.as_slice() {
                [a] => [*a, *a, *a, *a],
                [a, b] => [*a, *b, *a, *b],
                [a, b, c] => [*a, *b, *c, *b],
                [a, b, c, d, ..] => [*a, *b, *c, *d],
                [] => style.border_radii_pt,
            };
            style.border_radii_pt = radii;
            style.border_radius_pt = radii.into_iter().fold(0.0_f32, f32::max);
        }
        "border-top-left-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[0] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-top-right-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[1] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-bottom-right-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[2] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-bottom-left-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[3] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-color" => {
            mark_explicit_border(style);
            style.border_color = Some(trimmed.to_owned());
            for side in ["top", "right", "bottom", "left"] {
                set_side_border_color(style, side, trimmed);
            }
        }
        "border-inline-start-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            let phys = logical_to_physical_side(wm, "inline-start");
            set_side_border_color(style, phys, &col);
            if style.border_color.is_none() {
                style.border_color = Some(col.clone());
            }
            style.border_inline_start_color = Some(col);
        }
        "border-left-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            set_side_border_color(style, "left", &col);
            if !wm.is_vertical() {
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            } else {
                style.border_color = Some(col);
            }
        }
        "border-top-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            set_side_border_color(style, "top", &col);
            if wm.is_vertical() {
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            } else {
                style.border_color = Some(col);
            }
        }
        "border-right-color" => {
            mark_explicit_border(style);
            set_side_border_color(style, "right", trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "border-bottom-color" => {
            mark_explicit_border(style);
            set_side_border_color(style, "bottom", trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "border-block-start-color" | "border-block-end-color" | "border-inline-end-color" => {
            mark_explicit_border(style);
            let logical = &name["border-".len()..name.len() - "-color".len()];
            let phys = logical_to_physical_side(wm, logical);
            set_side_border_color(style, phys, trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "background-color" => {
            let lower = trimmed.to_ascii_lowercase();
            style.background_color =
                (!matches!(lower.as_str(), "none" | "transparent")).then(|| trimmed.to_owned());
        }
        "background-image" => {
            let lower = trimmed.to_ascii_lowercase();
            style.background_image =
                (!matches!(lower.as_str(), "none" | "")).then(|| trimmed.to_owned());
        }
        "background-size" => {
            if !trimmed.is_empty() {
                style.custom_properties.insert(
                    "--sorane-local-background-size".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "background-position" => {
            if !trimmed.is_empty() {
                style.custom_properties.insert(
                    "--sorane-local-background-position".to_owned(),
                    trimmed.to_owned(),
                );
            }
        }
        "background" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "none" | "transparent") {
                style.background_color = None;
                style.background_image = None;
            } else {
                if lower.contains("linear-gradient(") || lower.contains("url(") {
                    style.background_image = Some(trimmed.to_owned());
                }
                if !lower.starts_with("linear-gradient(")
                    && let Some(col) = extract_color_token(trimmed)
                {
                    style.background_color = Some(col);
                }
            }
        }
        "border-width" => {
            mark_explicit_border(style);
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.border_width = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: t.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        right: r.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        bottom: b.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        left: l.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                    },
                );
            }
        }
        "border-block-start" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "block-start");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.block_start = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.block_start = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-block-end" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "block-end");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.block_end = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.block_end = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-inline-start" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "inline-start");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.inline_start = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.inline_start = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            }
        }
        "border-inline-end" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "inline-end");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.inline_end = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.inline_end = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..];
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, side, bs);
                if bs == BorderStyle::None {
                    set_physical_edge(wm, &mut style.border_width, side, 0.0);
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.border_width, side, pt);
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, side, &col);
                let is_inline_start =
                    (!wm.is_vertical() && side == "left") || (wm.is_vertical() && side == "top");
                if is_inline_start {
                    if style.border_color.is_none() {
                        style.border_color = Some(col.clone());
                    }
                    style.border_inline_start_color = Some(col);
                } else {
                    style.border_color = Some(col);
                }
            }
        }

        // Fragmentation, Paged Media, GCPM, multi-column
        "page" => {
            let p = trimmed.to_ascii_lowercase();
            style.page = (p != "auto" && !p.is_empty()).then_some(trimmed.to_owned());
        }
        "break-before" | "page-break-before" => style.break_before = parse_break_value(trimmed),
        "break-after" | "page-break-after" => style.break_after = parse_break_value(trimmed),
        "break-inside" | "page-break-inside" => {
            style.break_inside = match trimmed.to_ascii_lowercase().as_str() {
                "avoid" | "avoid-page" | "avoid-column" => BreakInside::Avoid,
                _ => BreakInside::Auto,
            };
        }
        "box-decoration-break" | "-webkit-box-decoration-break" => {
            style.box_decoration_break = match trimmed.to_ascii_lowercase().as_str() {
                "clone" => BoxDecorationBreak::Clone,
                _ => BoxDecorationBreak::Slice,
            };
        }
        "orphans" => {
            if let Ok(n) = trimmed.parse::<u16>() {
                style.orphans = n.clamp(1, 100);
            }
        }
        "widows" => {
            if let Ok(n) = trimmed.parse::<u16>() {
                style.widows = n.clamp(1, 100);
            }
        }
        "float" => {
            let lower = trimmed.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("footnote(")
                && let Some(end) = rest.find(')')
            {
                let start = "footnote(".len();
                let stream = trimmed[start..start + end].trim();
                style.float = FloatValue::Footnote;
                if !stream.is_empty() {
                    style.footnote_stream = Some(stream.to_owned());
                }
            } else {
                style.float = match lower.as_str() {
                    "left" => FloatValue::Left,
                    "right" => FloatValue::Right,
                    "top" => FloatValue::Top,
                    "bottom" => FloatValue::Bottom,
                    "footnote" => FloatValue::Footnote,
                    "sidenote" | "margin-note" | "-sorane-sidenote" => FloatValue::Sidenote,
                    "block-start" => FloatValue::BlockStart,
                    "block-end" => FloatValue::BlockEnd,
                    "inline-start" => FloatValue::InlineStart,
                    "inline-end" => FloatValue::InlineEnd,
                    _ => FloatValue::None,
                };
            }
        }
        "clear" => {
            style.clear = match trimmed.to_ascii_lowercase().as_str() {
                "left" | "inline-start" => ClearValue::Left,
                "right" | "inline-end" => ClearValue::Right,
                "both" => ClearValue::Both,
                _ => ClearValue::None,
            };
        }
        "position" => {
            let lower = trimmed.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("running(")
                && let Some(end) = rest.find(')')
            {
                let start = "running(".len();
                let raw_ident = trimmed[start..start + end].trim();
                if !raw_ident.is_empty() {
                    style.position = PositionValue::Running(raw_ident.to_owned());
                }
            } else {
                style.position = match lower.as_str() {
                    "relative" => PositionValue::Relative,
                    "absolute" => PositionValue::Absolute,
                    "fixed" => PositionValue::Fixed,
                    "sticky" => PositionValue::Sticky,
                    _ => PositionValue::Static,
                };
            }
        }
        "top" => style.inset_top = parse_length_percentage(trimmed),
        "right" => style.inset_right = parse_length_percentage(trimmed),
        "bottom" => style.inset_bottom = parse_length_percentage(trimmed),
        "left" => style.inset_left = parse_length_percentage(trimmed),
        "inset" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.inset_top = Some(t);
                style.inset_right = Some(r);
                style.inset_bottom = Some(b);
                style.inset_left = Some(l);
            }
        }
        "string-set" => style.string_set = parse_string_set(trimmed),
        "counter-reset" => style.counter_reset = parse_counter_ops(trimmed, 0),
        "counter-set" => style.counter_set = parse_counter_ops(trimmed, 0),
        "counter-increment" => style.counter_increment = parse_counter_ops(trimmed, 1),
        "list-style" | "list-style-type" => {
            let mut found_none = false;
            let mut found_type: Option<String> = None;
            let mut found_pos: Option<String> = None;
            for tok in trimmed.split_whitespace() {
                let lower = tok.to_ascii_lowercase();
                if matches!(lower.as_str(), "inside" | "outside") {
                    if name == "list-style" {
                        found_pos = Some(lower);
                    }
                    continue;
                }
                if lower == "none" {
                    found_none = true;
                    found_type = None;
                    break;
                }
                if found_type.is_none() {
                    found_type = Some(lower);
                }
            }
            style.list_style_none = found_none;
            style.list_style_type = found_type;
            if name == "list-style" {
                style.custom_properties.insert(
                    "--sorane-list-style-position".to_owned(),
                    found_pos.unwrap_or_else(|| "outside".to_owned()),
                );
            }
        }
        "content" => {
            style.content = parse_content_value(trimmed);
            let mut parser = cssparser::Parser::new(trimmed);
            let mut has_quote_kw = false;
            while let Ok(tok) = parser.next() {
                if let cssparser::Token::Ident(id) = tok
                    && matches!(
                        id.to_ascii_lowercase().as_str(),
                        "open-quote" | "close-quote" | "no-open-quote" | "no-close-quote"
                    )
                {
                    has_quote_kw = true;
                    break;
                }
            }
            if has_quote_kw {
                style
                    .custom_properties
                    .insert("--sorane-content-raw".to_owned(), trimmed.to_owned());
            } else {
                style.custom_properties.remove("--sorane-content-raw");
            }
        }
        "column-count" => {
            let lower = trimmed.to_ascii_lowercase();
            style.column_count = if lower == "auto" {
                None
            } else {
                lower
                    .parse::<u8>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .map(|n| n.min(16))
            };
        }
        "columns" => {
            let mut found_count = None;
            for tok in trimmed.split_ascii_whitespace() {
                let lower = tok.to_ascii_lowercase();
                if lower == "auto" {
                    continue;
                }
                if let Ok(n) = lower.parse::<u8>()
                    && (1..=16).contains(&n)
                {
                    found_count = Some(n);
                }
            }
            style.column_count = found_count;
        }
        "column-gap" => {
            style.column_gap_pt = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .map(|pt| pt.clamp(0.0, 1000.0));
        }
        "column-rule" => {
            style.column_rule = (!trimmed.eq_ignore_ascii_case("none")).then(|| trimmed.to_owned());
        }
        "column-fill" => {
            style.column_fill = match trimmed.to_ascii_lowercase().as_str() {
                "balance" | "balance-all" => ColumnFill::Balance,
                _ => ColumnFill::Auto,
            };
        }
        "column-span" => {
            style.column_span = match trimmed.to_ascii_lowercase().as_str() {
                "all" => ColumnSpan::All,
                _ => ColumnSpan::None,
            };
        }
        "footnote-display" => {
            style.footnote_display = match trimmed.to_ascii_lowercase().as_str() {
                "inline" => FootnoteDisplay::Inline,
                "compact" => FootnoteDisplay::Compact,
                _ => FootnoteDisplay::Block,
            };
        }
        "footnote-policy" => {
            style.footnote_policy = match trimmed.to_ascii_lowercase().as_str() {
                "line" => FootnotePolicy::Line,
                "block" => FootnotePolicy::Block,
                _ => FootnotePolicy::Auto,
            };
        }
        "flex-direction" => {
            style.flex_direction = match trimmed.to_ascii_lowercase().as_str() {
                "row-reverse" => FlexDirectionStyle::RowReverse,
                "column" => FlexDirectionStyle::Column,
                "column-reverse" => FlexDirectionStyle::ColumnReverse,
                _ => FlexDirectionStyle::Row,
            };
        }
        "flex-wrap" => {
            style.flex_wrap = match trimmed.to_ascii_lowercase().as_str() {
                "wrap" => FlexWrapStyle::Wrap,
                "wrap-reverse" => FlexWrapStyle::WrapReverse,
                _ => FlexWrapStyle::NoWrap,
            };
        }
        "flex-grow" => {
            if let Ok(n) = trimmed.parse::<f32>()
                && n.is_finite()
                && n >= 0.0
            {
                style.flex_grow = n.min(10_000.0);
            }
        }
        "flex-shrink" => {
            if let Ok(n) = trimmed.parse::<f32>()
                && n.is_finite()
                && n >= 0.0
            {
                style.flex_shrink = n.min(10_000.0);
            }
        }
        "flex" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "none" => {
                    style.flex_grow = 0.0;
                    style.flex_shrink = 0.0;
                }
                "auto" => {
                    style.flex_grow = 1.0;
                    style.flex_shrink = 1.0;
                }
                _ => {
                    let nums: Vec<f32> = lower
                        .split_whitespace()
                        .filter_map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                        .collect();
                    if let Some(&g) = nums.first()
                        && g >= 0.0
                    {
                        style.flex_grow = g.min(10_000.0);
                        style.flex_shrink =
                            nums.get(1).copied().unwrap_or(1.0).clamp(0.0, 10_000.0);
                    }
                }
            }
        }
        "gap" => {
            if let Some([row_g, col_g]) = parse_box_shorthand_2(trimmed) {
                style.row_gap_pt = row_g
                    .to_pt(fs, root_fs, None)
                    .map(|pt| pt.clamp(0.0, 1000.0));
                style.column_gap_pt = col_g
                    .to_pt(fs, root_fs, None)
                    .map(|pt| pt.clamp(0.0, 1000.0));
            } else if let Some(pt) =
                parse_length_or_math(trimmed, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
            {
                let clamped = pt.clamp(0.0, 1000.0);
                style.row_gap_pt = Some(clamped);
                style.column_gap_pt = Some(clamped);
            }
        }
        "row-gap" => {
            style.row_gap_pt = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .map(|pt| pt.clamp(0.0, 1000.0));
        }
        "grid-template-columns" => {
            let lower = trimmed.to_ascii_lowercase();
            style.grid_template_columns = (lower != "none").then(|| trimmed.to_owned());
        }
        "align-items" => {
            style.align_items = match trimmed.to_ascii_lowercase().as_str() {
                "start" | "flex-start" => AlignItemsStyle::Start,
                "end" | "flex-end" => AlignItemsStyle::End,
                "center" => AlignItemsStyle::Center,
                _ => AlignItemsStyle::Stretch,
            };
        }
        "justify-content" => {
            style.justify_content = match trimmed.to_ascii_lowercase().as_str() {
                "end" | "flex-end" => JustifyContentStyle::End,
                "center" => JustifyContentStyle::Center,
                "space-between" => JustifyContentStyle::SpaceBetween,
                "space-around" => JustifyContentStyle::SpaceAround,
                "space-evenly" => JustifyContentStyle::SpaceEvenly,
                _ => JustifyContentStyle::Start,
            };
        }
        "-sorane-overprint" | "overprint" => {
            if let Some(mode) = super::OverprintMode::parse_css(trimmed) {
                style
                    .custom_properties
                    .insert("--sorane-overprint".to_owned(), mode.css_name().to_owned());
            }
        }
        "-sorane-processing-step" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" || lower == "normal" {
                style
                    .custom_properties
                    .insert("--sorane-processing-step".to_owned(), "none".to_owned());
            } else if let Some(step) = super::ProcessingStep::parse_css(trimmed) {
                style
                    .custom_properties
                    .insert("--sorane-processing-step".to_owned(), step.to_css_value());
            }
        }
        "-sorane-paragraph-start-bracket" => {
            if let Some(mode) = super::ParagraphStartBracket::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-paragraph-start-bracket".to_owned(),
                    mode.css_name().to_owned(),
                );
            }
        }
        "-sorane-gyodori" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("auto") {
                style.custom_properties.remove("--sorane-gyodori");
            } else if let Ok(n) = trimmed.parse::<u8>()
                && n >= 1
            {
                style
                    .custom_properties
                    .insert("--sorane-gyodori".to_owned(), n.min(16).to_string());
            }
        }
        "-sorane-jidori" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("auto") {
                style.custom_properties.remove("--sorane-jidori");
            } else if let Ok(n) = trimmed.parse::<u16>()
                && n >= 2
            {
                style
                    .custom_properties
                    .insert("--sorane-jidori".to_owned(), n.min(64).to_string());
            }
        }
        "-sorane-gyodori-trim" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "auto" | "start" | "none") {
                style
                    .custom_properties
                    .insert("--sorane-local-gyodori-trim".to_owned(), lower);
            }
        }
        "-sorane-warichu-brackets" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "auto" | "always" | "none") {
                style
                    .custom_properties
                    .insert("--sorane-warichu-brackets".to_owned(), lower);
            }
        }
        "-sorane-widow-chars" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed == "0" || trimmed == "1" {
                style.custom_properties.remove("--sorane-widow-chars");
            } else if let Ok(n) = trimmed.parse::<u8>()
                && n >= 2
            {
                style
                    .custom_properties
                    .insert("--sorane-widow-chars".to_owned(), n.min(6).to_string());
            }
        }
        "-sorane-mojigumi-preset" => {
            if let Some(preset) = super::MojigumiPreset::parse_css(trimmed) {
                style.custom_properties.insert(
                    "--sorane-mojigumi-preset".to_owned(),
                    preset.css_name().to_owned(),
                );
                match preset {
                    super::MojigumiPreset::Standard => {
                        style.text_spacing_trim = TextSpacingTrim::Normal;
                        style.space_all = false;
                        style.custom_properties.insert(
                            "--sorane-paragraph-start-bracket".to_owned(),
                            super::ParagraphStartBracket::Auto.css_name().to_owned(),
                        );
                    }
                    super::MojigumiPreset::YakumonoHankaku => {
                        style.text_spacing_trim = TextSpacingTrim::TrimAll;
                        style.space_all = false;
                        style.custom_properties.insert(
                            "--sorane-paragraph-start-bracket".to_owned(),
                            super::ParagraphStartBracket::Flush.css_name().to_owned(),
                        );
                    }
                    super::MojigumiPreset::GyomatsuHankaku => {
                        style.text_spacing_trim = TextSpacingTrim::Normal;
                        style.space_all = false;
                        style.hanging_punctuation = HangingPunctuation::AllowEnd;
                        style.custom_properties.insert(
                            "--sorane-paragraph-start-bracket".to_owned(),
                            super::ParagraphStartBracket::HalfWidth
                                .css_name()
                                .to_owned(),
                        );
                    }
                    super::MojigumiPreset::GyomatsuZenkaku => {
                        style.text_spacing_trim = TextSpacingTrim::SpaceAll;
                        style.space_all = true;
                        style.hanging_punctuation = HangingPunctuation::None;
                        style.custom_properties.insert(
                            "--sorane-paragraph-start-bracket".to_owned(),
                            super::ParagraphStartBracket::FullWidth
                                .css_name()
                                .to_owned(),
                        );
                    }
                }
            }
        }
        "-sorane-spread-span" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" || lower == "auto" {
                style.custom_properties.remove("--sorane-local-spread-span");
            } else if lower == "both" || lower == "spread" {
                style
                    .custom_properties
                    .insert("--sorane-local-spread-span".to_owned(), "both".to_owned());
            }
        }
        // Screen-only and currently unmodeled properties are safely ignored per spec.
        _ => {}
    }
}

/// Split a CSS shorthand declaration on top-level ASCII whitespace while keeping function calls
/// (such as `rgb(200, 0, 0)` or `device-cmyk(0, 1, 1, 0)`) and quoted strings intact.
fn split_css_top_level_tokens(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut start: Option<usize> = None;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            if start.is_none() {
                start = Some(i);
            }
            quote = Some(b);
        } else if b == b'(' {
            if start.is_none() {
                start = Some(i);
            }
            paren_depth += 1;
        } else if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
        } else if b.is_ascii_whitespace() && paren_depth == 0 {
            if let Some(s) = start.take() {
                out.push(&raw[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
        i += 1;
    }
    if let Some(s) = start {
        out.push(&raw[s..]);
    }
    out
}

fn mark_explicit_border(style: &mut ComputedStyle) {
    style
        .custom_properties
        .insert("--sorane-local-border-explicit".to_owned(), "1".to_owned());
}

fn border_style_keyword(bs: BorderStyle) -> &'static str {
    match bs {
        BorderStyle::Solid => "solid",
        BorderStyle::Dashed => "dashed",
        BorderStyle::Dotted => "dotted",
        BorderStyle::Double => "double",
        BorderStyle::None => "none",
    }
}

fn set_side_border_style(style: &mut ComputedStyle, side: &str, bs: BorderStyle) {
    let key = match side {
        "top" => "--sorane-local-border-top-style",
        "right" => "--sorane-local-border-right-style",
        "bottom" => "--sorane-local-border-bottom-style",
        "left" => "--sorane-local-border-left-style",
        _ => return,
    };
    style
        .custom_properties
        .insert(key.to_owned(), border_style_keyword(bs).to_owned());
}

fn set_side_border_color(style: &mut ComputedStyle, side: &str, color: &str) {
    let key = match side {
        "top" => "--sorane-local-border-top-color",
        "right" => "--sorane-local-border-right-color",
        "bottom" => "--sorane-local-border-bottom-color",
        "left" => "--sorane-local-border-left-color",
        _ => return,
    };
    style
        .custom_properties
        .insert(key.to_owned(), color.to_owned());
}

fn logical_to_physical_side(wm: WritingMode, logical: &str) -> &'static str {
    match (wm, logical) {
        (WritingMode::HorizontalTb, "block-start") => "top",
        (WritingMode::HorizontalTb, "block-end") => "bottom",
        (WritingMode::HorizontalTb, "inline-start") => "left",
        (WritingMode::HorizontalTb, "inline-end") => "right",
        (WritingMode::VerticalRl, "block-start") => "right",
        (WritingMode::VerticalRl, "block-end") => "left",
        (WritingMode::VerticalRl, "inline-start") => "top",
        (WritingMode::VerticalRl, "inline-end") => "bottom",
        (WritingMode::VerticalLr, "block-start") => "left",
        (WritingMode::VerticalLr, "block-end") => "right",
        (WritingMode::VerticalLr, "inline-start") => "top",
        (WritingMode::VerticalLr, "inline-end") => "bottom",
        _ => "top",
    }
}

pub(super) fn extract_color_token(raw: &str) -> Option<String> {
    let lower_all = raw.to_ascii_lowercase();
    for prefix in [
        "rgba(",
        "rgb(",
        "device-cmyk(",
        "cmyk(",
        "spot(",
        "hsla(",
        "hsl(",
    ] {
        if let Some(start) = lower_all.find(prefix)
            && let Some(rel_end) = raw[start..].find(')')
        {
            return Some(raw[start..=start + rel_end].trim().to_owned());
        }
    }
    for tok in raw.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if lower.starts_with('#')
            || matches!(
                lower.as_str(),
                "black"
                    | "white"
                    | "red"
                    | "gray"
                    | "grey"
                    | "blue"
                    | "green"
                    | "silver"
                    | "navy"
                    | "teal"
                    | "maroon"
                    | "olive"
                    | "purple"
                    | "orange"
                    | "yellow"
                    | "transparent"
            )
        {
            return Some(tok.to_owned());
        }
    }
    None
}

fn apply_font_variant_tokens(
    target: &mut Vec<OpenTypeFeature>,
    lower: &str,
    reset_category: Option<&[[u8; 4]]>,
) {
    if let Some(tags) = reset_category {
        target.retain(|f| !tags.contains(&f.tag));
    }
    for tok in lower.split_ascii_whitespace() {
        match tok {
            "normal" => {}
            "none" => {
                if reset_category.is_none() || reset_category.is_some_and(|t| t.contains(b"liga")) {
                    for tag in [*b"liga", *b"clig", *b"dlig", *b"hlig", *b"calt"] {
                        target.push(OpenTypeFeature::new(tag, 0));
                    }
                }
            }
            "common-ligatures" => {
                target.push(OpenTypeFeature::new(*b"liga", 1));
                target.push(OpenTypeFeature::new(*b"clig", 1));
            }
            "no-common-ligatures" => {
                target.push(OpenTypeFeature::new(*b"liga", 0));
                target.push(OpenTypeFeature::new(*b"clig", 0));
            }
            "discretionary-ligatures" => target.push(OpenTypeFeature::new(*b"dlig", 1)),
            "no-discretionary-ligatures" => target.push(OpenTypeFeature::new(*b"dlig", 0)),
            "historical-ligatures" => target.push(OpenTypeFeature::new(*b"hlig", 1)),
            "no-historical-ligatures" => target.push(OpenTypeFeature::new(*b"hlig", 0)),
            "contextual" => target.push(OpenTypeFeature::new(*b"calt", 1)),
            "no-contextual" => target.push(OpenTypeFeature::new(*b"calt", 0)),
            "lining-nums" => target.push(OpenTypeFeature::new(*b"lnum", 1)),
            "oldstyle-nums" => target.push(OpenTypeFeature::new(*b"onum", 1)),
            "proportional-nums" => target.push(OpenTypeFeature::new(*b"pnum", 1)),
            "tabular-nums" => target.push(OpenTypeFeature::new(*b"tnum", 1)),
            "diagonal-fractions" => target.push(OpenTypeFeature::new(*b"frac", 1)),
            "stacked-fractions" => target.push(OpenTypeFeature::new(*b"afrc", 1)),
            "ordinal" => target.push(OpenTypeFeature::new(*b"ordn", 1)),
            "slashed-zero" => target.push(OpenTypeFeature::new(*b"zero", 1)),
            "jis78" => target.push(OpenTypeFeature::new(*b"jp78", 1)),
            "jis83" => target.push(OpenTypeFeature::new(*b"jp83", 1)),
            "jis90" => target.push(OpenTypeFeature::new(*b"jp90", 1)),
            "jis04" => target.push(OpenTypeFeature::new(*b"jp04", 1)),
            "simplified" => target.push(OpenTypeFeature::new(*b"smpl", 1)),
            "traditional" => target.push(OpenTypeFeature::new(*b"trad", 1)),
            "full-width" => target.push(OpenTypeFeature::new(*b"fwid", 1)),
            "proportional-width" => target.push(OpenTypeFeature::new(*b"pwid", 1)),
            "ruby" => target.push(OpenTypeFeature::new(*b"ruby", 1)),
            "small-caps" => target.push(OpenTypeFeature::new(*b"smcp", 1)),
            "all-small-caps" => {
                target.push(OpenTypeFeature::new(*b"smcp", 1));
                target.push(OpenTypeFeature::new(*b"c2sc", 1));
            }
            "petite-caps" => target.push(OpenTypeFeature::new(*b"pcap", 1)),
            "all-petite-caps" => {
                target.push(OpenTypeFeature::new(*b"pcap", 1));
                target.push(OpenTypeFeature::new(*b"c2pc", 1));
            }
            "unicase" => target.push(OpenTypeFeature::new(*b"unic", 1)),
            "titling-caps" => target.push(OpenTypeFeature::new(*b"titl", 1)),
            _ => {}
        }
    }
    *target = canonicalize_features(target);
}

pub(super) fn extract_border_style_token(raw: &str) -> Option<BorderStyle> {
    for tok in raw.split_ascii_whitespace() {
        match tok.to_ascii_lowercase().as_str() {
            "solid" => return Some(BorderStyle::Solid),
            "dashed" => return Some(BorderStyle::Dashed),
            "dotted" => return Some(BorderStyle::Dotted),
            "double" => return Some(BorderStyle::Double),
            "none" | "hidden" => return Some(BorderStyle::None),
            _ => {}
        }
    }
    None
}
