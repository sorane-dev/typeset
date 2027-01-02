// SPDX-License-Identifier: MIT OR Apache-2.0

//! Atomization of [`VerticalInlineItem`] streams into positioned-ready [`VAtom`] units
//! (UAX #50 upright/rotated segmentation, TCY, ruby, warichu, and kanbun annotations).

use crate::{
    font::{FontBundle, FontId, FontVariation, OpenTypeFeature},
    inline::{ColorRgba, PaintColor},
    ja::{
        VerticalOrientation, is_inseparable_pair, is_jlreq_emphasis_exempt, is_kinsoku_no_end,
        is_kinsoku_no_start, is_uax50_transformed_rotated, iter_ivs_clusters, vertical_orientation,
    },
    style::{LineBreak, OverprintMode, ProcessingStep, RubyAlign, RubyPosition, TextSpacingTrim},
};

use super::{
    KanbunMarkKind, ShapedVerticalSegment, VAtom, VAtomKind, VerticalDecorationStyle,
    VerticalInlineItem,
};

type UnwrappedVerticalItem<'a> = (
    &'a VerticalInlineItem,
    Option<&'a PaintColor>,
    Option<&'a PaintColor>,
    OverprintMode,
    Option<&'a ProcessingStep>,
    &'a [FontVariation],
    Option<&'a VerticalDecorationStyle>,
);

pub(super) fn unwrap_prepress(mut item: &VerticalInlineItem) -> UnwrappedVerticalItem<'_> {
    let mut paint: Option<&PaintColor> = None;
    let mut inline_bg_paint: Option<&PaintColor> = None;
    let mut overprint = OverprintMode::Auto;
    let mut processing_step: Option<&ProcessingStep> = None;
    let mut font_variations: &[FontVariation] = &[];
    let mut decoration: Option<&VerticalDecorationStyle> = None;
    loop {
        match item {
            VerticalInlineItem::PrepressWrapped {
                paint: p,
                inline_bg_paint: bg,
                overprint: op,
                processing_step: ps,
                inner,
            } => {
                if paint.is_none() {
                    paint = p.as_ref();
                }
                if inline_bg_paint.is_none() {
                    inline_bg_paint = bg.as_ref();
                }
                if overprint == OverprintMode::Auto && *op != OverprintMode::Auto {
                    overprint = *op;
                }
                if processing_step.is_none() {
                    processing_step = ps.as_ref();
                }
                item = inner.as_ref();
            }
            VerticalInlineItem::VariationWrapped {
                font_variations: vars,
                inner,
            } => {
                if font_variations.is_empty() && !vars.is_empty() {
                    font_variations = vars.as_slice();
                }
                item = inner.as_ref();
            }
            VerticalInlineItem::DecorationWrapped {
                decoration: dec,
                inner,
            } => {
                if decoration.is_none() {
                    decoration = Some(dec);
                }
                item = inner.as_ref();
            }
            _ => break,
        }
    }
    (
        item,
        paint,
        inline_bg_paint,
        overprint,
        processing_step,
        font_variations,
        decoration,
    )
}

pub(super) fn effective_vertical_cjk_features(
    base: &[OpenTypeFeature],
    trim: TextSpacingTrim,
) -> Vec<OpenTypeFeature> {
    let mut out = base.to_vec();
    match trim {
        TextSpacingTrim::SpaceAll => {
            for tag in [*b"vchw", *b"vhal", *b"vpal"] {
                if !out.iter().any(|f| f.tag == tag) {
                    out.push(OpenTypeFeature::new(tag, 0));
                }
            }
        }
        TextSpacingTrim::TrimAll => {
            if !out.iter().any(|f| f.tag == *b"vhal" || f.tag == *b"vpal") {
                out.push(OpenTypeFeature::new(*b"vhal", 1));
            }
            if !out.iter().any(|f| f.tag == *b"vkrn") {
                out.push(OpenTypeFeature::new(*b"vkrn", 1));
            }
        }
        _ => {
            if !out.iter().any(|f| f.tag == *b"vkrn") {
                out.push(OpenTypeFeature::new(*b"vkrn", 1));
            }
        }
    }
    crate::font::canonicalize_features(&out)
}

#[allow(clippy::too_many_arguments)]
fn build_vertical_ruby_atom(
    base: &str,
    ruby_text: &str,
    secondary: Option<(&str, RubyPosition)>,
    font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    ruby_position: RubyPosition,
    ruby_align: RubyAlign,
    href: Option<String>,
    fonts: &FontBundle,
) -> VAtom {
    let ruby_fs = (font_size_pt * 0.5).max(5.5);
    let (base_runs, base_h) = shape_vertical_segmented(base, font_size_pt, bold, false, fonts);
    let ruby_feat = [OpenTypeFeature::new(*b"ruby", 1)];
    let (ruby_runs, ruby_h) =
        shape_vertical_segmented_with_features(ruby_text, ruby_fs, false, false, &ruby_feat, fonts);
    let (secondary_ruby_position, secondary_ruby_runs, secondary_ruby_h) =
        if let Some((sec_text, sec_pos)) = secondary {
            let eff_sec_pos = if sec_pos == ruby_position {
                match ruby_position {
                    RubyPosition::Over => RubyPosition::Under,
                    RubyPosition::Under => RubyPosition::Over,
                }
            } else {
                sec_pos
            };
            let (sr, sh) = shape_vertical_segmented_with_features(
                sec_text, ruby_fs, false, false, &ruby_feat, fonts,
            );
            (Some(eff_sec_pos), sr, sh)
        } else {
            (None, Vec::new(), 0.0)
        };
    let slot_h = base_h
        .max(ruby_h)
        .max(secondary_ruby_h)
        .max(font_size_pt * 0.5);
    VAtom {
        kind: VAtomKind::Ruby {
            base_font_size_pt: font_size_pt,
            bold,
            color,
            ruby_position,
            ruby_align,
            href,
            base_text: base.to_owned(),
            ruby_text: ruby_text.to_owned(),
            base_runs,
            ruby_runs,
            base_h,
            ruby_h,
            secondary_ruby_position,
            secondary_ruby_runs,
            secondary_ruby_h,
        },
        first_char: base.chars().next().unwrap_or(' '),
        last_char: base.chars().last().unwrap_or(' '),
        advance_pt: slot_h,
        font_size_pt,
        is_single_char: false,
        has_side_annotation: true,
        has_ruby: true,
        lang: None,
        paint: None,
        inline_bg_paint: None,
        overprint: OverprintMode::Auto,
        processing_step: None,
        font_variations: Vec::new(),
        decoration: VerticalDecorationStyle::default(),
    }
}

pub(super) fn split_vertical_ruby_atom(atom: &VAtom, fonts: &FontBundle) -> Option<Vec<VAtom>> {
    let VAtomKind::Ruby {
        base_font_size_pt,
        bold,
        color,
        ruby_position,
        ruby_align,
        href,
        base_text,
        ruby_text,
        secondary_ruby_position,
        ..
    } = &atom.kind
    else {
        return None;
    };
    if secondary_ruby_position.is_some() {
        return None;
    }
    let parts = crate::inline::split_group_ruby_graphemes(base_text, ruby_text);
    if parts.len() < 2 {
        return None;
    }
    Some(
        parts
            .into_iter()
            .map(|(sub_b, sub_r)| {
                let mut sub = build_vertical_ruby_atom(
                    &sub_b,
                    &sub_r,
                    None,
                    *base_font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                );
                sub.lang = atom.lang.clone();
                sub.paint = atom.paint.clone();
                sub.inline_bg_paint = atom.inline_bg_paint.clone();
                sub.overprint = atom.overprint;
                sub.processing_step = atom.processing_step.clone();
                sub.font_variations = atom.font_variations.clone();
                sub.decoration = atom.decoration.clone();
                sub
            })
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_vertical_warichu_atoms(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    href: Option<String>,
    first_max_h: f32,
    next_max_h: f32,
    fonts: &FontBundle,
) -> Vec<VAtom> {
    let fs = (font_size_pt * 0.5).max(1.0);
    let first_cap = (first_max_h / fs).floor().max(1.0) as usize;
    let next_cap = (next_max_h / fs).floor().max(1.0) as usize;
    let boundaries: Vec<_> = icu_segmenter::GraphemeClusterSegmenter::new()
        .segment_str(text)
        .collect();
    let count = boundaries.len().saturating_sub(1);
    let legal = |idx: usize| {
        let (a, b) = text.split_at(boundaries[idx]);
        let (Some(l), Some(r)) = (a.chars().next_back(), b.chars().next()) else {
            return true;
        };
        !is_kinsoku_no_end(l)
            && !is_kinsoku_no_start(r, LineBreak::Strict)
            && !is_inseparable_pair(l, r)
    };
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut is_first = true;
    while start < count {
        let capacity = if is_first { first_cap } else { next_cap };
        let max_end = (start + 2 * capacity).min(count);
        let end = (start + 1..=max_end)
            .rev()
            .find(|&idx| legal(idx))
            .unwrap_or(max_end);
        let mid = start + (end - start).div_ceil(2);
        let split = ((start + 1).max(end.saturating_sub(capacity))
            ..=(start + capacity).min(end.saturating_sub(1)))
            .filter(|&idx| legal(idx))
            .min_by_key(|idx| idx.abs_diff(mid))
            .unwrap_or(mid);
        let mut advance = 0_f32;
        let columns = [start..split, split..end].map(|range| {
            let (runs, h) = shape_vertical_segmented(
                &text[boundaries[range.start]..boundaries[range.end]],
                fs,
                bold,
                false,
                fonts,
            );
            advance = advance.max(h);
            runs
        });
        let slice = &text[boundaries[start]..boundaries[end]];
        out.push(VAtom {
            kind: VAtomKind::Warichu {
                raw_text: slice.to_owned(),
                bold,
                columns,
                color,
                href: href.clone(),
            },
            first_char: slice.chars().next().unwrap_or(' '),
            last_char: slice.chars().next_back().unwrap_or(' '),
            advance_pt: advance,
            font_size_pt,
            is_single_char: false,
            has_side_annotation: false,
            has_ruby: false,
            lang: None,
            paint: None,
            inline_bg_paint: None,
            overprint: OverprintMode::Auto,
            processing_step: None,
            font_variations: Vec::new(),
            decoration: VerticalDecorationStyle::default(),
        });
        start = end;
        is_first = false;
    }
    out
}

pub(super) fn split_vertical_warichu_atom(
    atom: &VAtom,
    rem_h: f32,
    max_h: f32,
    fonts: &FontBundle,
) -> Option<Vec<VAtom>> {
    let VAtomKind::Warichu {
        raw_text,
        bold,
        color,
        href,
        ..
    } = &atom.kind
    else {
        return None;
    };
    if rem_h < atom.font_size_pt {
        return None;
    }
    let mut chunks = build_vertical_warichu_atoms(
        raw_text,
        atom.font_size_pt,
        *bold,
        *color,
        href.clone(),
        rem_h,
        max_h,
        fonts,
    );
    if chunks.len() < 2 || chunks[0].advance_pt > rem_h + 0.5 {
        return None;
    }
    for sub in &mut chunks {
        sub.lang = atom.lang.clone();
        sub.paint = atom.paint.clone();
        sub.inline_bg_paint = atom.inline_bg_paint.clone();
        sub.overprint = atom.overprint;
        sub.processing_step = atom.processing_step.clone();
        sub.font_variations = atom.font_variations.clone();
        sub.decoration = atom.decoration.clone();
    }
    Some(chunks)
}

fn kanbun_unicode_fallback_char(ch: char) -> Option<char> {
    match ch {
        '\u{3190}' => Some('‐'),
        '\u{3191}' => Some('レ'),
        '\u{3192}' => Some('一'),
        '\u{3193}' => Some('二'),
        '\u{3194}' => Some('三'),
        '\u{3195}' => Some('四'),
        '\u{3196}' => Some('上'),
        '\u{3197}' => Some('中'),
        '\u{3198}' => Some('下'),
        '\u{3199}' => Some('甲'),
        '\u{319A}' => Some('乙'),
        '\u{319B}' => Some('丙'),
        '\u{319C}' => Some('丁'),
        '\u{319D}' => Some('天'),
        '\u{319E}' => Some('地'),
        '\u{319F}' => Some('人'),
        _ => None,
    }
}

fn resolve_kanbun_text(text: &str, bold: bool, fonts: &FontBundle) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(fb) = kanbun_unicode_fallback_char(ch) {
            let covered = fonts
                .select_font_for_char(ch, bold, false)
                .is_some_and(|fid| fonts.covers_char(fid, ch));
            out.push(if covered { ch } else { fb });
        } else {
            out.push(ch);
        }
    }
    out
}

fn build_kanbun_atom(
    kind: KanbunMarkKind,
    text: &str,
    base_font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    fonts: &FontBundle,
) -> VAtom {
    let resolved = resolve_kanbun_text(text.trim(), bold, fonts);
    let mark_fs = (base_font_size_pt * 0.45).max(4.5);
    let (runs, total_h) = shape_vertical_segmented(&resolved, mark_fs, bold, false, fonts);
    let advance_pt = match kind {
        KanbunMarkKind::Kaeriten => 0.0,
        KanbunMarkKind::Okurigana => {
            if total_h > base_font_size_pt * 0.55 {
                (total_h - base_font_size_pt * 0.45).max(0.0)
            } else {
                0.0
            }
        }
        KanbunMarkKind::Tateten => total_h.max(mark_fs * 0.65),
    };
    let first_char = resolved.chars().next().unwrap_or('レ');
    let last_char = resolved.chars().last().unwrap_or(first_char);
    VAtom {
        kind: VAtomKind::KanbunAnnotation {
            kind,
            base_font_size_pt,
            mark_font_size_pt: mark_fs,
            color,
            runs,
            total_h,
        },
        first_char,
        last_char,
        advance_pt,
        font_size_pt: base_font_size_pt,
        is_single_char: false,
        has_side_annotation: matches!(kind, KanbunMarkKind::Kaeriten | KanbunMarkKind::Okurigana),
        has_ruby: false,
        lang: None,
        paint: None,
        inline_bg_paint: None,
        overprint: OverprintMode::Auto,
        processing_step: None,
        font_variations: Vec::new(),
        decoration: VerticalDecorationStyle::default(),
    }
}

pub(super) fn shape_vertical_segmented(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    mono: bool,
    fonts: &FontBundle,
) -> (Vec<ShapedVerticalSegment>, f32) {
    shape_vertical_segmented_with_features(text, font_size_pt, bold, mono, &[], fonts)
}

pub(super) fn shape_vertical_segmented_with_features(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    mono: bool,
    features: &[OpenTypeFeature],
    fonts: &FontBundle,
) -> (Vec<ShapedVerticalSegment>, f32) {
    let clusters = iter_ivs_clusters(text);
    if clusters.is_empty() {
        return (Vec::new(), 0.0);
    }
    let mut runs = Vec::new();
    let mut total_h = 0.0_f32;
    let first = clusters[0];
    let mut cur_font = fonts
        .select_font_for_cluster(first.base, first.selector, bold, mono)
        .unwrap_or(FontId(0));
    let mut start = first.byte_start;
    for c in &clusters[1..] {
        let next_font = fonts
            .select_font_for_cluster(c.base, c.selector, bold, mono)
            .unwrap_or(cur_font);
        if next_font != cur_font {
            let slice = &text[start..c.byte_start];
            let shaped =
                fonts.shape_run_vertical_with_features(cur_font, slice, font_size_pt, features);
            total_h += shaped.advance_pt;
            runs.push((cur_font, slice.to_owned(), shaped.glyphs, shaped.advance_pt));
            cur_font = next_font;
            start = c.byte_start;
        }
    }
    let tail = &text[start..];
    if !tail.is_empty() {
        let shaped = fonts.shape_run_vertical_with_features(cur_font, tail, font_size_pt, features);
        total_h += shaped.advance_pt;
        runs.push((cur_font, tail.to_owned(), shaped.glyphs, shaped.advance_pt));
    }
    (runs, total_h)
}

pub(super) fn atomize_items(
    items: &[VerticalInlineItem],
    item_langs: &[Option<String>],
    fonts: &FontBundle,
    max_h: f32,
    spacing_trim: TextSpacingTrim,
) -> Vec<VAtom> {
    let mut out = Vec::new();
    for (item_idx, raw_item) in items.iter().enumerate() {
        let item_lang = item_langs.get(item_idx).and_then(|l| l.as_ref());
        let (item, item_paint, item_bg_paint, item_overprint, item_step, item_vars, item_dec) =
            unwrap_prepress(raw_item);
        let atom_start = out.len();
        match item {
            VerticalInlineItem::PrepressWrapped { .. }
            | VerticalInlineItem::VariationWrapped { .. }
            | VerticalInlineItem::DecorationWrapped { .. } => {}
            VerticalInlineItem::KanbunAnnotation {
                kind,
                text,
                font_size_pt,
                bold,
                color,
            } => {
                if !text.trim().is_empty() {
                    out.push(build_kanbun_atom(
                        *kind,
                        text,
                        *font_size_pt,
                        *bold,
                        *color,
                        fonts,
                    ));
                }
            }
            VerticalInlineItem::Warichu {
                text,
                font_size_pt,
                bold,
                color,
                href,
            } => {
                out.extend(build_vertical_warichu_atoms(
                    text,
                    *font_size_pt,
                    *bold,
                    *color,
                    href.clone(),
                    max_h,
                    max_h,
                    fonts,
                ));
            }
            VerticalInlineItem::Leader { .. } => {
                // Handled by `layout_vertical_leader_items` before atomization.
            }
            VerticalInlineItem::LineBreak => {
                out.push(VAtom {
                    kind: VAtomKind::Break,
                    first_char: '\n',
                    last_char: '\n',
                    advance_pt: 0.0,
                    font_size_pt: 0.0,
                    is_single_char: true,
                    has_side_annotation: false,
                    has_ruby: false,
                    lang: None,
                    paint: None,
                    inline_bg_paint: None,
                    overprint: OverprintMode::Auto,
                    processing_step: None,
                    font_variations: Vec::new(),
                    decoration: VerticalDecorationStyle::default(),
                });
            }
            VerticalInlineItem::TateChuYoko {
                text,
                font_size_pt,
                bold,
                color,
                emphasis,
                href,
            }
            | VerticalInlineItem::StyledTateChuYoko {
                text,
                font_size_pt,
                bold,
                color,
                emphasis,
                href,
                ..
            } => {
                let (family, mono, underline, line_through, inline_bg) = match item {
                    VerticalInlineItem::StyledTateChuYoko {
                        font_family,
                        mono,
                        underline,
                        line_through,
                        inline_bg,
                        ..
                    } => (
                        font_family.as_deref(),
                        *mono,
                        *underline,
                        *line_through,
                        *inline_bg,
                    ),
                    _ => (None, false, false, false, None),
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let first_ch = trimmed.chars().next().unwrap_or('0');
                let last_ch = trimmed.chars().last().unwrap_or('0');
                let fid = fonts
                    .select_font_for_char_family(first_ch, family, *bold, false, mono)
                    .unwrap_or(FontId(0));
                let raw_shaped = fonts.shape_run(fid, trimmed, *font_size_pt);
                let max_w = *font_size_pt;
                let (eff_fs, shaped) =
                    if raw_shaped.advance_pt > max_w && raw_shaped.advance_pt > 0.0 {
                        let scaled = *font_size_pt * (max_w / raw_shaped.advance_pt);
                        (scaled, fonts.shape_run(fid, trimmed, scaled))
                    } else {
                        (*font_size_pt, raw_shaped)
                    };
                out.push(VAtom {
                    kind: VAtomKind::TateChuYoko {
                        text: trimmed.to_owned(),
                        font_id: fid,
                        eff_font_size_pt: eff_fs,
                        underline,
                        line_through,
                        inline_bg,
                        base_font_size_pt: *font_size_pt,
                        color: *color,
                        glyphs: shaped.glyphs,
                        horiz_advance_pt: shaped.advance_pt,
                        emphasis: *emphasis,
                        href: href.clone(),
                        footnote_call: None,
                        shoulder_offset_pt: 0.0,
                    },
                    first_char: first_ch,
                    last_char: last_ch,
                    advance_pt: *font_size_pt,
                    font_size_pt: *font_size_pt,
                    is_single_char: false,
                    has_side_annotation: emphasis.is_some(),
                    has_ruby: false,
                    lang: None,
                    paint: None,
                    inline_bg_paint: None,
                    overprint: OverprintMode::Auto,
                    processing_step: None,
                    font_variations: Vec::new(),
                    decoration: VerticalDecorationStyle::default(),
                });
            }
            VerticalInlineItem::Ruby {
                base,
                ruby_text,
                font_size_pt,
                bold,
                color,
                ruby_position,
                ruby_align,
                href,
            } => {
                if base.is_empty() {
                    continue;
                }
                out.push(build_vertical_ruby_atom(
                    base,
                    ruby_text,
                    None,
                    *font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                ));
            }
            VerticalInlineItem::DoubleRuby {
                base,
                ruby_text,
                secondary_ruby_text,
                font_size_pt,
                bold,
                color,
                ruby_position,
                secondary_ruby_position,
                ruby_align,
                href,
            } => {
                if base.is_empty() {
                    continue;
                }
                let sec = if secondary_ruby_text.is_empty() {
                    None
                } else {
                    Some((secondary_ruby_text.as_str(), *secondary_ruby_position))
                };
                out.push(build_vertical_ruby_atom(
                    base,
                    ruby_text,
                    sec,
                    *font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                ));
            }
            VerticalInlineItem::Text {
                text,
                font_size_pt,
                bold,
                mono,
                font_family,
                color,
                orientation,
                emphasis,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
                letter_spacing_pt,
            }
            | VerticalInlineItem::StyledText {
                text,
                font_size_pt,
                bold,
                mono,
                font_family,
                color,
                orientation,
                emphasis,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
                letter_spacing_pt,
                ..
            } => {
                // JLREQ §4.2.5 合印 (aijirushi): render short vertical footnote/sidenote call
                // labels (1–3 chars such as `1`, `1)`, `*1`, `※1`, `(1)`) upright as compact
                // right-shoulder TCY (肩付き) instead of 90°-rotated sideways ASCII.
                let trimmed_call = text.trim();
                if footnote_call.is_some()
                    && !trimmed_call.is_empty()
                    && trimmed_call.chars().count() <= 3
                {
                    let first_ch = trimmed_call.chars().next().unwrap_or('1');
                    let last_ch = trimmed_call.chars().last().unwrap_or('1');
                    let fid = fonts
                        .select_font_for_char_family(
                            first_ch,
                            font_family.as_deref(),
                            *bold,
                            false,
                            *mono,
                        )
                        .unwrap_or(FontId(0));
                    let raw_shaped = fonts.shape_run(fid, trimmed_call, *font_size_pt);
                    let max_w = (*font_size_pt * 1.25).max(7.5);
                    let (eff_fs, shaped) =
                        if raw_shaped.advance_pt > max_w && raw_shaped.advance_pt > 0.0 {
                            let scaled = (*font_size_pt * (max_w / raw_shaped.advance_pt)).max(4.5);
                            (scaled, fonts.shape_run(fid, trimmed_call, scaled))
                        } else {
                            (*font_size_pt, raw_shaped)
                        };
                    out.push(VAtom {
                        kind: VAtomKind::TateChuYoko {
                            text: trimmed_call.to_owned(),
                            font_id: fid,
                            eff_font_size_pt: eff_fs,
                            underline: *underline,
                            line_through: *line_through,
                            inline_bg: *inline_bg,
                            base_font_size_pt: *font_size_pt,
                            color: *color,
                            glyphs: shaped.glyphs,
                            horiz_advance_pt: shaped.advance_pt,
                            emphasis: None,
                            href: href.clone(),
                            footnote_call: *footnote_call,
                            shoulder_offset_pt: *font_size_pt * 0.65,
                        },
                        first_char: first_ch,
                        last_char: last_ch,
                        advance_pt: *font_size_pt,
                        font_size_pt: *font_size_pt,
                        is_single_char: false,
                        has_side_annotation: false,
                        has_ruby: false,
                        lang: None,
                        paint: None,
                        inline_bg_paint: None,
                        overprint: OverprintMode::Auto,
                        processing_step: None,
                        font_variations: item_vars.to_vec(),
                        decoration: VerticalDecorationStyle::default(),
                    });
                    if item_lang.is_some()
                        || item_paint.is_some()
                        || item_bg_paint.is_some()
                        || item_overprint != OverprintMode::Auto
                        || item_step.is_some()
                        || item_dec.is_some()
                    {
                        for atom in &mut out[atom_start..] {
                            if let Some(lang) = item_lang {
                                atom.lang = Some(lang.clone());
                            }
                            if let Some(p) = item_paint {
                                atom.paint = Some(p.clone());
                            }
                            if let Some(bg) = item_bg_paint {
                                atom.inline_bg_paint = Some(bg.clone());
                            }
                            if item_overprint != OverprintMode::Auto {
                                atom.overprint = item_overprint;
                            }
                            if let Some(ps) = item_step {
                                atom.processing_step = Some(ps.clone());
                            }
                            if let Some(dec) = item_dec {
                                atom.decoration = dec.clone();
                            }
                        }
                    }
                    continue;
                }
                let raw_font_features: &[OpenTypeFeature] = match item {
                    VerticalInlineItem::StyledText { font_features, .. } => {
                        font_features.as_slice()
                    }
                    _ => &[],
                };
                let eff_vert_features =
                    effective_vertical_cjk_features(raw_font_features, spacing_trim);
                let clusters = iter_ivs_clusters(text);
                let mut i = 0usize;
                while i < clusters.len() {
                    let c = clusters[i];
                    if c.base == '\n' {
                        out.push(VAtom {
                            kind: VAtomKind::Break,
                            first_char: '\n',
                            last_char: '\n',
                            advance_pt: 0.0,
                            font_size_pt: *font_size_pt,
                            is_single_char: true,
                            has_side_annotation: false,
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: Vec::new(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                        i += 1;
                        continue;
                    }
                    if c.base == '\r' {
                        i += 1;
                        continue;
                    }
                    if matches!(c.base, '\u{3190}'..='\u{319F}') {
                        let k_kind = if c.base == '\u{3190}' {
                            KanbunMarkKind::Tateten
                        } else {
                            KanbunMarkKind::Kaeriten
                        };
                        out.push(build_kanbun_atom(
                            k_kind,
                            c.slice,
                            *font_size_pt,
                            *bold,
                            *color,
                            fonts,
                        ));
                        i += 1;
                        continue;
                    }
                    let orient = vertical_orientation(c.base, *orientation);
                    if orient == VerticalOrientation::Rotated {
                        if c.base.is_ascii_whitespace() {
                            let fid = fonts
                                .select_font_for_char_family(
                                    ' ',
                                    font_family.as_deref(),
                                    *bold,
                                    false,
                                    *mono,
                                )
                                .unwrap_or(FontId(0));
                            let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                            let shaped = fonts.shape_run_full_lang(
                                fid,
                                " ",
                                eff_fs,
                                false,
                                raw_font_features,
                                item_vars,
                                item_lang.map(String::as_str),
                            );
                            out.push(VAtom {
                                kind: VAtomKind::Rotated {
                                    text: " ".to_owned(),
                                    font_id: fid,
                                    font_size_pt: eff_fs,
                                    color: *color,
                                    glyphs: shaped.glyphs,
                                    href: href.clone(),
                                    footnote_call: *footnote_call,
                                    underline: *underline,
                                    line_through: *line_through,
                                    inline_bg: *inline_bg,
                                },
                                first_char: ' ',
                                last_char: ' ',
                                advance_pt: shaped.advance_pt.max(eff_fs * 0.25),
                                font_size_pt: *font_size_pt,
                                is_single_char: true,
                                has_side_annotation: false,
                                has_ruby: false,
                                lang: None,
                                paint: None,
                                inline_bg_paint: None,
                                overprint: OverprintMode::Auto,
                                processing_step: None,
                                font_variations: item_vars.to_vec(),
                                decoration: VerticalDecorationStyle::default(),
                            });
                            i += 1;
                            continue;
                        }
                        // Group contiguous non-whitespace rotated runs sharing the same font.
                        let fid = fonts
                            .select_font_for_cluster_family(
                                c.base,
                                c.selector,
                                font_family.as_deref(),
                                *bold,
                                false,
                                *mono,
                            )
                            .unwrap_or(FontId(0));
                        let start = c.byte_start;
                        let mut end = c.byte_end;
                        let first_ch = c.base;
                        let mut last_ch = c.base;
                        i += 1;
                        while i < clusters.len() {
                            let nc = clusters[i];
                            if nc.base.is_ascii_whitespace()
                                || nc.base == '\n'
                                || nc.base == '\r'
                                || vertical_orientation(nc.base, *orientation)
                                    != VerticalOrientation::Rotated
                            {
                                break;
                            }
                            let nfid = fonts
                                .select_font_for_cluster_family(
                                    nc.base,
                                    nc.selector,
                                    font_family.as_deref(),
                                    *bold,
                                    false,
                                    *mono,
                                )
                                .unwrap_or(fid);
                            if nfid != fid {
                                break;
                            }
                            end = nc.byte_end;
                            last_ch = nc.base;
                            i += 1;
                        }
                        let slice = &text[start..end];
                        let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                        let shaped = fonts.shape_run_full_lang(
                            fid,
                            slice,
                            eff_fs,
                            false,
                            raw_font_features,
                            item_vars,
                            item_lang.map(String::as_str),
                        );
                        out.push(VAtom {
                            kind: VAtomKind::Rotated {
                                text: slice.to_owned(),
                                font_id: fid,
                                font_size_pt: eff_fs,
                                color: *color,
                                glyphs: shaped.glyphs,
                                href: href.clone(),
                                footnote_call: *footnote_call,
                                underline: *underline,
                                line_through: *line_through,
                                inline_bg: *inline_bg,
                            },
                            first_char: first_ch,
                            last_char: last_ch,
                            advance_pt: shaped.advance_pt,
                            font_size_pt: *font_size_pt,
                            is_single_char: slice.chars().count() == 1,
                            has_side_annotation: false,
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: item_vars.to_vec(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                    } else {
                        let fid = fonts
                            .select_font_for_cluster_family(
                                c.base,
                                c.selector,
                                font_family.as_deref(),
                                *bold,
                                false,
                                *mono,
                            )
                            .unwrap_or(FontId(0));
                        let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                        // UAX #50 `Tr` fallback: when a Transformed-Rotated character (e.g. brackets,
                        // dashes, prolonged sound mark) lacks a `vert` GSUB substitution in `fid`,
                        // rotate the horizontal glyph 90° clockwise centered in the vertical column.
                        if orient == VerticalOrientation::TransformedUpright
                            && is_uax50_transformed_rotated(c.base)
                            && !fonts.has_vert_substitution(fid, c.base)
                        {
                            let shaped = fonts.shape_run_full_lang(
                                fid,
                                c.slice,
                                eff_fs,
                                false,
                                raw_font_features,
                                item_vars,
                                item_lang.map(String::as_str),
                            );
                            let adv = if letter_spacing_pt.abs() > 0.001 {
                                (shaped.advance_pt + *letter_spacing_pt).max(0.0)
                            } else {
                                shaped.advance_pt
                            };
                            out.push(VAtom {
                                kind: VAtomKind::Rotated {
                                    text: c.slice.to_owned(),
                                    font_id: fid,
                                    font_size_pt: eff_fs,
                                    color: *color,
                                    glyphs: shaped.glyphs,
                                    href: href.clone(),
                                    footnote_call: *footnote_call,
                                    underline: *underline,
                                    line_through: *line_through,
                                    inline_bg: *inline_bg,
                                },
                                first_char: c.base,
                                last_char: c.base,
                                advance_pt: adv.max(eff_fs * 0.5),
                                font_size_pt: *font_size_pt,
                                is_single_char: true,
                                has_side_annotation: false,
                                has_ruby: false,
                                lang: None,
                                paint: None,
                                inline_bg_paint: None,
                                overprint: OverprintMode::Auto,
                                processing_step: None,
                                font_variations: item_vars.to_vec(),
                                decoration: VerticalDecorationStyle::default(),
                            });
                            i += 1;
                            continue;
                        }
                        let shaped = fonts.shape_run_vertical_full_lang(
                            fid,
                            c.slice,
                            eff_fs,
                            &eff_vert_features,
                            item_vars,
                            item_lang.map(String::as_str),
                        );
                        let adv = if letter_spacing_pt.abs() > 0.001 {
                            (shaped.advance_pt + *letter_spacing_pt).max(0.0)
                        } else {
                            shaped.advance_pt
                        };
                        let emphasis = emphasis.filter(|_| !is_jlreq_emphasis_exempt(c.base));
                        out.push(VAtom {
                            kind: VAtomKind::Upright {
                                text: c.slice.to_owned(),
                                font_id: fid,
                                font_size_pt: eff_fs,
                                font_features: eff_vert_features.clone(),
                                color: *color,
                                emphasis,
                                href: href.clone(),
                                footnote_call: *footnote_call,
                                underline: *underline,
                                line_through: *line_through,
                                inline_bg: *inline_bg,
                                letter_spacing_pt: *letter_spacing_pt,
                            },
                            first_char: c.base,
                            last_char: c.base,
                            advance_pt: adv,
                            font_size_pt: *font_size_pt,
                            is_single_char: true,
                            has_side_annotation: emphasis.is_some(),
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: item_vars.to_vec(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                        i += 1;
                    }
                }
            }
        }
        if item_lang.is_some()
            || item_paint.is_some()
            || item_bg_paint.is_some()
            || item_overprint != OverprintMode::Auto
            || item_step.is_some()
            || !item_vars.is_empty()
            || item_dec.is_some()
        {
            for atom in &mut out[atom_start..] {
                if let Some(lang) = item_lang {
                    atom.lang = Some(lang.clone());
                }
                if let Some(p) = item_paint {
                    atom.paint = Some(p.clone());
                }
                if let Some(bg) = item_bg_paint {
                    atom.inline_bg_paint = Some(bg.clone());
                }
                if item_overprint != OverprintMode::Auto {
                    atom.overprint = item_overprint;
                }
                if let Some(ps) = item_step {
                    atom.processing_step = Some(ps.clone());
                }
                if atom.font_variations.is_empty() && !item_vars.is_empty() {
                    atom.font_variations = item_vars.to_vec();
                }
                if let Some(dec) = item_dec {
                    atom.decoration = dec.clone();
                }
            }
        }
    }
    out
}
