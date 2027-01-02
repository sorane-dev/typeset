// SPDX-License-Identifier: MIT OR Apache-2.0

//! Font matching, mixed-script shaping, text wrapping, and low-level drawing helpers
//! for [`super::CatalogDocument`] pagination.

use crate::{
    css::values::PageSize,
    font::{FontBundle, FontId, FontVariation, ShapingSession, normalize_font_family_name},
    inline::{ColorRgba, PaintColor},
    ja::is_variation_selector,
    layout::{DrawItem, PageFragment, RectPt, SemanticTag, TaggedDrawItem},
    style::{PageMarks, PhysicalEdges},
};

use super::{COLOR_ACCENT, COLOR_MUTED, COLOR_WHITE, CatalogTypography};

/// Split text into `(base, optional_vs, byte_start, byte_end)` grapheme clusters sufficient
/// for CJK repertoire catalogs, delegating to [`crate::ja::iter_ivs_clusters`].
pub(super) fn split_ivs_clusters(text: &str) -> Vec<(char, Option<char>, usize, usize)> {
    crate::ja::iter_ivs_clusters(text)
        .into_iter()
        .map(|c| (c.base, c.selector, c.byte_start, c.byte_end))
        .collect()
}

pub(super) struct CatalogFontMatcher<'a> {
    fonts: &'a FontBundle,
    glyph_ids: Vec<FontId>,
    ui_regular_ids: Vec<FontId>,
    ui_bold_ids: Vec<FontId>,
    mono_ids: Vec<FontId>,
    all_ids: Vec<FontId>,
    glyph_variations: Vec<Vec<FontVariation>>,
    ui_bold_variations: Vec<Vec<FontVariation>>,
}

impl<'a> CatalogFontMatcher<'a> {
    pub(super) fn new(fonts: &'a FontBundle, typo: &CatalogTypography) -> Self {
        let faces = fonts.faces();
        let glyph_norm = normalize_font_family_name(&typo.glyph_family);
        let ui_norm = normalize_font_family_name(&typo.ui_family);
        let mono_norm = normalize_font_family_name(&typo.mono_family);

        let matches_family = |idx: usize, target: &str| {
            let f = &faces[idx];
            f.family.as_deref() == Some(target)
                || f.aliases.iter().any(|a| a == target)
                || f.open_type_families.iter().any(|a| a == target)
        };

        let all_ids: Vec<FontId> = (0..faces.len()).map(FontId).collect();
        let glyph_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &glyph_norm))
            .map(FontId)
            .collect();
        let ui_regular_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &ui_norm) && !faces[i].italic && faces[i].weight <= 500)
            .map(FontId)
            .collect();
        let ui_bold_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &ui_norm) && !faces[i].italic && faces[i].weight >= 600)
            .map(FontId)
            .collect();
        let mono_ids: Vec<FontId> = (0..faces.len())
            .filter(|&i| matches_family(i, &mono_norm) && !faces[i].italic)
            .map(FontId)
            .collect();

        let glyph_variations = (0..faces.len())
            .map(|i| {
                let id = FontId(i);
                if let Some(w) = typo.glyph_weight {
                    let wt = w.round().clamp(100.0, 900.0) as u16;
                    fonts.resolve_variations(id, typo.glyph_size_pt, wt, false, &[])
                } else {
                    Vec::new()
                }
            })
            .collect();

        let ui_bold_variations = (0..faces.len())
            .map(|i| fonts.resolve_variations(FontId(i), 7.0, 700, false, &[]))
            .collect();

        Self {
            fonts,
            glyph_ids,
            ui_regular_ids,
            ui_bold_ids,
            mono_ids,
            all_ids,
            glyph_variations,
            ui_bold_variations,
        }
    }

    fn pick_from(
        &self,
        candidates: &[FontId],
        base: char,
        selector: Option<char>,
    ) -> Option<FontId> {
        if let Some(vs) = selector
            && let Some(&id) = candidates
                .iter()
                .find(|&&id| self.fonts.face_covers_ivs(id.0, base, vs))
        {
            return Some(id);
        }
        candidates
            .iter()
            .find(|&&id| self.fonts.covers_char(id, base))
            .copied()
    }

    fn select_glyph(&self, base: char, selector: Option<char>) -> FontId {
        self.pick_from(&self.glyph_ids, base, selector)
            .or_else(|| self.pick_from(&self.all_ids, base, selector))
            .unwrap_or(FontId(0))
    }

    fn select_ui(&self, base: char, selector: Option<char>, bold: bool) -> FontId {
        if bold {
            self.pick_from(&self.ui_bold_ids, base, selector)
                .or_else(|| self.pick_from(&self.ui_regular_ids, base, selector))
                .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
                .or_else(|| self.pick_from(&self.all_ids, base, selector))
                .unwrap_or(FontId(0))
        } else {
            self.pick_from(&self.ui_regular_ids, base, selector)
                .or_else(|| self.pick_from(&self.ui_bold_ids, base, selector))
                .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
                .or_else(|| self.pick_from(&self.all_ids, base, selector))
                .unwrap_or(FontId(0))
        }
    }

    fn select_mono(&self, base: char, selector: Option<char>) -> FontId {
        self.pick_from(&self.mono_ids, base, selector)
            .or_else(|| self.pick_from(&self.ui_regular_ids, base, selector))
            .or_else(|| self.pick_from(&self.glyph_ids, base, selector))
            .or_else(|| self.pick_from(&self.all_ids, base, selector))
            .unwrap_or(FontId(0))
    }
}

#[derive(Clone, Copy)]
pub(super) enum TextRole {
    Glyph,
    Ui,
    UiBold,
    Mono,
}

pub(super) struct ShapedSegment {
    font_id: FontId,
    text: String,
    glyphs: Vec<crate::font::ShapedGlyph>,
    advance_pt: f32,
    variations: Vec<FontVariation>,
}

pub(super) fn shape_mixed_text(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
) -> (Vec<ShapedSegment>, f32) {
    if text.is_empty() {
        return (Vec::new(), 0.0);
    }
    let clusters = split_ivs_clusters(text);
    let mut segs: Vec<ShapedSegment> = Vec::new();
    let mut total_adv = 0.0_f32;

    let mut run_font: Option<FontId> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;

    let mut flush = |segs: &mut Vec<ShapedSegment>,
                     total_adv: &mut f32,
                     fid: FontId,
                     start: usize,
                     end: usize| {
        let slice = &text[start..end];
        let vars: &[FontVariation] = match role {
            TextRole::Glyph => &matcher.glyph_variations[fid.0],
            TextRole::UiBold => &matcher.ui_bold_variations[fid.0],
            TextRole::Ui | TextRole::Mono => &[],
        };
        let shaped = session.shape_run_full(fid, slice, font_size_pt, false, &[], vars, None);
        *total_adv += shaped.advance_pt;
        segs.push(ShapedSegment {
            font_id: fid,
            text: slice.to_owned(),
            glyphs: shaped.glyphs,
            advance_pt: shaped.advance_pt,
            variations: vars.to_vec(),
        });
    };

    for (base, vs, s, e) in clusters {
        let fid = match role {
            TextRole::Glyph => matcher.select_glyph(base, vs),
            TextRole::Ui => matcher.select_ui(base, vs, false),
            TextRole::UiBold => matcher.select_ui(base, vs, true),
            TextRole::Mono => matcher.select_mono(base, vs),
        };
        if run_font == Some(fid) {
            run_end = e;
        } else {
            if let Some(prev) = run_font {
                flush(&mut segs, &mut total_adv, prev, run_start, run_end);
            }
            run_font = Some(fid);
            run_start = s;
            run_end = e;
        }
    }
    if let Some(prev) = run_font {
        flush(&mut segs, &mut total_adv, prev, run_start, run_end);
    }
    (segs, total_adv)
}

pub(super) fn measure_mixed_text(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let clusters = split_ivs_clusters(text);
    let mut total_adv = 0.0_f32;
    let mut run_font: Option<FontId> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;

    let mut flush = |total_adv: &mut f32, fid: FontId, start: usize, end: usize| {
        let slice = &text[start..end];
        let vars: &[FontVariation] = match role {
            TextRole::Glyph => &matcher.glyph_variations[fid.0],
            TextRole::UiBold => &matcher.ui_bold_variations[fid.0],
            TextRole::Ui | TextRole::Mono => &[],
        };
        *total_adv +=
            session.measure_run_advance_full(fid, slice, font_size_pt, false, &[], vars, None, 0.0);
    };

    for (base, vs, s, e) in clusters {
        let fid = match role {
            TextRole::Glyph => matcher.select_glyph(base, vs),
            TextRole::Ui => matcher.select_ui(base, vs, false),
            TextRole::UiBold => matcher.select_ui(base, vs, true),
            TextRole::Mono => matcher.select_mono(base, vs),
        };
        if run_font == Some(fid) {
            run_end = e;
        } else {
            if let Some(prev) = run_font {
                flush(&mut total_adv, prev, run_start, run_end);
            }
            run_font = Some(fid);
            run_start = s;
            run_end = e;
        }
    }
    if let Some(prev) = run_font {
        flush(&mut total_adv, prev, run_start, run_end);
    }
    total_adv
}

/// Reusable text styling bundle for [`CatalogCanvas`] drawing helpers.
#[derive(Clone, Copy)]
pub(super) struct TextStyle {
    pub(super) role: TextRole,
    pub(super) font_size_pt: f32,
    pub(super) color: ColorRgba,
}

impl TextStyle {
    pub(super) const fn new(role: TextRole, font_size_pt: f32, color: ColorRgba) -> Self {
        Self {
            role,
            font_size_pt,
            color,
        }
    }
}

/// Parameters for drawing running header, outer-edge thumb tab, and footer folio chrome.
pub(super) struct ChromeSpec<'a> {
    pub(super) page_size: PageSize,
    pub(super) margins: PhysicalEdges<f32>,
    pub(super) section_title: &'a str,
    pub(super) range_label: &'a str,
    pub(super) thumb_label: &'a str,
    pub(super) thumb_slot: usize,
    pub(super) total_sections: usize,
    pub(super) page_num: usize,
}

/// Borrowing canvas pairing a page's draw-item buffer with font matching and shaping state.
pub(super) struct CatalogCanvas<'a, 'm, 's> {
    pub(super) items: &'a mut Vec<TaggedDrawItem>,
    pub(super) matcher: &'a CatalogFontMatcher<'m>,
    pub(super) session: &'a mut ShapingSession<'s>,
}

impl<'a, 'm, 's> CatalogCanvas<'a, 'm, 's> {
    pub(super) fn new(
        items: &'a mut Vec<TaggedDrawItem>,
        matcher: &'a CatalogFontMatcher<'m>,
        session: &'a mut ShapingSession<'s>,
    ) -> Self {
        Self {
            items,
            matcher,
            session,
        }
    }

    pub(super) fn push_segments_linked(
        &mut self,
        tag: SemanticTag,
        segs: Vec<ShapedSegment>,
        pos: (f32, f32),
        font_size_pt: f32,
        color: ColorRgba,
        href: Option<&str>,
    ) {
        let (mut x, baseline_y) = pos;
        for (idx, seg) in segs.into_iter().enumerate() {
            let adv = seg.advance_pt;
            let run_href = if idx == 0 {
                href.map(str::to_owned)
            } else {
                None
            };
            self.items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x,
                    baseline_y,
                    font_id: seg.font_id,
                    font_size_pt,
                    color: PaintColor::Rgba(color),
                    text: seg.text,
                    glyphs: seg.glyphs,
                    advance_pt: adv,
                    rotation_deg: 0.0,
                    href: run_href,
                    font_variations: seg.variations,
                    lang: None,
                },
            });
            x += adv;
        }
    }

    pub(super) fn draw_text(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        pos: (f32, f32),
    ) -> f32 {
        self.draw_text_linked(tag, style, text, pos, None)
    }

    pub(super) fn draw_text_linked(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        pos: (f32, f32),
        href: Option<&str>,
    ) -> f32 {
        let (segs, adv) = shape_mixed_text(
            self.matcher,
            self.session,
            style.role,
            text,
            style.font_size_pt,
        );
        self.push_segments_linked(tag, segs, pos, style.font_size_pt, style.color, href);
        adv
    }

    pub(super) fn draw_text_right(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        right_pos: (f32, f32),
    ) -> f32 {
        let (segs, adv) = shape_mixed_text(
            self.matcher,
            self.session,
            style.role,
            text,
            style.font_size_pt,
        );
        self.push_segments_linked(
            tag,
            segs,
            (right_pos.0 - adv, right_pos.1),
            style.font_size_pt,
            style.color,
            None,
        );
        adv
    }

    pub(super) fn draw_text_centered(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        center_pos: (f32, f32),
    ) -> f32 {
        let (segs, adv) = shape_mixed_text(
            self.matcher,
            self.session,
            style.role,
            text,
            style.font_size_pt,
        );
        self.push_segments_linked(
            tag,
            segs,
            (center_pos.0 - adv * 0.5, center_pos.1),
            style.font_size_pt,
            style.color,
            None,
        );
        adv
    }

    fn shape_fitted(
        &mut self,
        style: TextStyle,
        text: &str,
        max_w: f32,
    ) -> (Vec<ShapedSegment>, f32, f32) {
        let (mut segs, mut adv) = shape_mixed_text(
            self.matcher,
            self.session,
            style.role,
            text,
            style.font_size_pt,
        );
        let mut actual_fs = style.font_size_pt;
        if max_w > 0.0 && adv > max_w {
            let scale = (max_w / adv).clamp(0.70, 1.0);
            actual_fs = style.font_size_pt * scale;
            (segs, adv) = shape_mixed_text(self.matcher, self.session, style.role, text, actual_fs);
        }
        (segs, adv, actual_fs)
    }

    pub(super) fn draw_text_fit(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        pos: (f32, f32),
        max_w: f32,
    ) -> f32 {
        let (segs, adv, actual_fs) = self.shape_fitted(style, text, max_w);
        self.push_segments_linked(tag, segs, pos, actual_fs, style.color, None);
        adv
    }

    pub(super) fn draw_text_right_fit(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        right_pos: (f32, f32),
        max_w: f32,
    ) -> f32 {
        let (segs, adv, actual_fs) = self.shape_fitted(style, text, max_w);
        self.push_segments_linked(
            tag,
            segs,
            (right_pos.0 - adv, right_pos.1),
            actual_fs,
            style.color,
            None,
        );
        adv
    }

    pub(super) fn draw_text_centered_fit(
        &mut self,
        tag: SemanticTag,
        style: TextStyle,
        text: &str,
        center_pos: (f32, f32),
        max_w: f32,
        href: Option<&str>,
    ) -> f32 {
        let (segs, adv, actual_fs) = self.shape_fitted(style, text, max_w);
        self.push_segments_linked(
            tag,
            segs,
            (center_pos.0 - adv * 0.5, center_pos.1),
            actual_fs,
            style.color,
            href,
        );
        adv
    }

    /// Center a specimen glyph visually inside `rect` using font metrics.
    pub(super) fn draw_glyph_centered_in_box(
        &mut self,
        glyph: &str,
        rect: RectPt,
        font_size_pt: f32,
        color: ColorRgba,
        href: Option<&str>,
    ) {
        if glyph.is_empty() {
            return;
        }
        let (segs, adv) = shape_mixed_text(
            self.matcher,
            self.session,
            TextRole::Glyph,
            glyph,
            font_size_pt,
        );
        let fid = segs.first().map(|s| s.font_id).unwrap_or(FontId(0));
        let m = self.matcher.fonts.metrics(fid, font_size_pt);
        // Optical vertical center between ascent and descent.
        let baseline_y = rect.y + rect.h * 0.5 + (m.ascent_pt - m.descent_pt) * 0.5;
        let x = rect.x + (rect.w - adv) * 0.5;
        self.push_segments_linked(
            SemanticTag::Paragraph,
            segs,
            (x, baseline_y),
            font_size_pt,
            color,
            href,
        );
    }

    pub(super) fn draw_chrome(&mut self, spec: &ChromeSpec<'_>) {
        let left_x = spec.margins.left;
        let right_x = spec.page_size.width_pt - spec.margins.right;
        let header_y = (spec.margins.top - 10.0).max(16.0);

        // Running header text + hairline rule
        self.draw_text(
            SemanticTag::Artifact,
            TextStyle::new(TextRole::UiBold, 7.0, COLOR_ACCENT),
            spec.section_title,
            (left_x, header_y),
        );
        if !spec.range_label.is_empty() {
            self.draw_text_right(
                SemanticTag::Artifact,
                TextStyle::new(TextRole::Mono, 6.5, COLOR_MUTED),
                spec.range_label,
                (right_x, header_y),
            );
        }
        push_line(
            self.items,
            left_x,
            header_y + 4.0,
            right_x,
            header_y + 4.0,
            COLOR_ACCENT,
            0.65,
        );

        // Outer-edge thumb index tab
        if !spec.thumb_label.is_empty() {
            let usable_h =
                (spec.page_size.height_pt - spec.margins.top - spec.margins.bottom - 24.0)
                    .max(60.0);
            let tab_h = (usable_h / spec.total_sections.max(4) as f32).clamp(32.0, 62.0);
            let tab_y = spec.margins.top + 8.0 + (spec.thumb_slot as f32) * (tab_h + 6.0);
            let tab_w = 18.0_f32;
            let tab_x = spec.page_size.width_pt - tab_w;
            push_rect(
                self.items,
                RectPt {
                    x: tab_x,
                    y: tab_y,
                    w: tab_w,
                    h: tab_h,
                },
                Some(COLOR_ACCENT),
                None,
            );
            // Stack chars vertically inside the outer-edge tab for crisp reading.
            let chars: Vec<char> = spec.thumb_label.chars().collect();
            let fs = 6.2_f32;
            let step = 8.4_f32;
            let total_txt_h = chars.len() as f32 * step;
            let mut cy = tab_y + (tab_h - total_txt_h) * 0.5 + 6.6;
            for ch in chars {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                self.draw_text_centered(
                    SemanticTag::Artifact,
                    TextStyle::new(TextRole::UiBold, fs, COLOR_WHITE),
                    s,
                    (tab_x + tab_w * 0.5, cy),
                );
                cy += step;
            }
        }

        // Footer folio
        let footer_y = spec.page_size.height_pt - spec.margins.bottom * 0.45;
        self.draw_text_centered(
            SemanticTag::Artifact,
            TextStyle::new(TextRole::Mono, 7.0, COLOR_MUTED),
            &format!("— {} —", spec.page_num),
            (spec.page_size.width_pt * 0.5, footer_y),
        );
    }
}

pub(super) fn push_rect(
    items: &mut Vec<TaggedDrawItem>,
    rect: RectPt,
    fill: Option<ColorRgba>,
    stroke: Option<(ColorRgba, f32)>,
) {
    if fill.is_none() && stroke.is_none() {
        return;
    }
    items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::Rect {
            rect,
            fill: fill.map(PaintColor::Rgba),
            stroke: stroke.map(|(c, w)| (PaintColor::Rgba(c), w)),
        },
    });
}

pub(super) fn push_line(
    items: &mut Vec<TaggedDrawItem>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: ColorRgba,
    width_pt: f32,
) {
    items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            color: PaintColor::Rgba(color),
            width_pt,
        },
    });
}

pub(super) fn new_page(
    page_number: usize,
    page_size: PageSize,
    margins: PhysicalEdges<f32>,
    items: Vec<TaggedDrawItem>,
) -> PageFragment {
    PageFragment {
        page_number,
        display_page_number: page_number,
        page_counter_style: None,
        page_name: None,
        size: page_size,
        margin_pt: margins,
        bleed_pt: 0.0,
        marks: PageMarks::default(),
        marks_style: crate::style::MarkStyle::default(),
        fold_marks_x_pt: Vec::new(),
        baseline_grid_pt: None,
        items,
    }
}

fn is_kinsoku_head(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    matches!(
        ch,
        '、' | '。'
            | '・'
            | '：'
            | '；'
            | '！'
            | '？'
            | '）'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〉'
            | '》'
            | '，'
            | '．'
            | 'ー'
            | '〜'
            | '…'
            | ')'
            | ']'
            | '}'
            | ','
            | '.'
            | ':'
            | ';'
            | '!'
            | '?'
    )
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '+' | '.' | '/' | ':' | '#')
}

/// Tokenize a single line into atomic wrapping units: ASCII word-like runs (never split mid-word)
/// plus trailing ASCII spaces, or individual non-ASCII characters (with any following variation selector).
fn tokenize_for_wrap(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_ascii_word_char(ch) {
            let mut tok = String::new();
            tok.push(ch);
            while let Some(&next) = chars.peek() {
                if is_ascii_word_char(next) {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            while let Some(&next) = chars.peek() {
                if next == ' ' {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            tokens.push(tok);
        } else if ch == ' ' {
            let mut tok = String::from(' ');
            while let Some(&next) = chars.peek() {
                if next == ' ' {
                    tok.push(next);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            tokens.push(tok);
        } else {
            let mut tok = String::new();
            tok.push(ch);
            if let Some(&next) = chars.peek()
                && is_variation_selector(next)
            {
                tok.push(next);
                let _ = chars.next();
            }
            tokens.push(tok);
        }
    }
    tokens
}

pub(super) fn wrap_text_to_width(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    role: TextRole,
    text: &str,
    font_size_pt: f32,
    max_width_pt: f32,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let tokens = tokenize_for_wrap(line);
        let mut cur_tokens: Vec<String> = Vec::new();
        for tok in tokens {
            let trimmed_tok = tok.trim_end();
            let mut candidate = String::new();
            for t in &cur_tokens {
                candidate.push_str(t);
            }
            candidate.push_str(trimmed_tok);
            let width = measure_mixed_text(matcher, session, role, &candidate, font_size_pt);
            if width > max_width_pt && !cur_tokens.is_empty() {
                if is_kinsoku_head(trimmed_tok)
                    && cur_tokens.len() > 1
                    && let Some(carried) = cur_tokens.pop()
                {
                    let finished: String = cur_tokens.drain(..).collect();
                    let finished = finished.trim_end().to_owned();
                    if !finished.is_empty() {
                        out.push(finished);
                    }
                    cur_tokens.push(carried);
                    cur_tokens.push(tok);
                } else {
                    let finished: String = cur_tokens.drain(..).collect();
                    let finished = finished.trim_end().to_owned();
                    if !finished.is_empty() {
                        out.push(finished);
                    }
                    let start_tok = tok.trim_start().to_owned();
                    if !start_tok.is_empty() {
                        cur_tokens.push(start_tok);
                    }
                }
            } else {
                cur_tokens.push(tok);
            }
        }
        let tail: String = cur_tokens.into_iter().collect();
        let tail = tail.trim_end().to_owned();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}
