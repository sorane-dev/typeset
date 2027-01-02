// SPDX-License-Identifier: MIT OR Apache-2.0

//! GCPM PDF bookmark evaluation/recording and double-page spread-spanning figure layout.

use super::*;

impl<'a> Paginator<'a> {
    pub(super) fn is_spread_spanning_box(&self, b: &LayoutBox) -> bool {
        if b.style.spread_span() {
            return true;
        }
        let Some(nid) = b.dom_node else {
            return false;
        };
        if self.doc.dom.has_class(nid, "sorane-spread-figure")
            || self.doc.dom.has_class(nid, "spread")
        {
            return true;
        }
        self.doc.dom.attr(nid, "data-spread-span").is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("both") || t.eq_ignore_ascii_case("spread")
        })
    }

    fn find_spread_media_and_caption(&self, root: &LayoutBox) -> (Option<BoxId>, Option<String>) {
        let mut media_box = None;
        let mut caption_text = None;
        let mut stack = vec![root.id];
        let mut visited = 0usize;
        while let Some(bid) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            let cur = self.tree.get(bid);
            if media_box.is_none()
                && matches!(
                    cur.kind,
                    BoxKind::Replaced(
                        crate::box_tree::ReplacedKind::Svg { .. }
                            | crate::box_tree::ReplacedKind::Image { .. }
                    )
                )
            {
                media_box = Some(bid);
            }
            if caption_text.is_none() && cur.tag.as_deref() == Some("figcaption") {
                let txt = types::collect_plain_text(self.tree, bid).trim().to_owned();
                if !txt.is_empty() {
                    caption_text = Some(txt);
                }
            }
            for &cid in cur.children.iter().rev() {
                stack.push(cid);
            }
        }
        (media_box, caption_text)
    }

    /// Lay out a figure/image/SVG spanning across two facing pages (verso `2k` + recto `2k+1`)
    /// with exact spine clipping (handling both LTR left-bound and RTL `vertical-rl` right-bound spreads).
    pub(super) fn layout_spread_spanning_figure(&mut self, b: &LayoutBox) -> bool {
        let (Some(media_bid), caption) = self.find_spread_media_and_caption(b) else {
            return false;
        };
        let media = self.tree.get(media_bid);
        enum SpreadPayload {
            Svg(Vec<u8>, String, f32, f32),
            Raster(Vec<u8>, ImageFormat, String, f32, f32),
        }
        let payload = match &media.kind {
            BoxKind::Replaced(crate::box_tree::ReplacedKind::Svg { xml }) => {
                let bytes = xml.as_bytes().to_vec();
                let (iw, ih) =
                    types::measure_svg_intrinsic_size(&bytes, &self.usvg_fontdb, (600.0, 300.0));
                SpreadPayload::Svg(bytes, String::new(), iw.max(1.0), ih.max(1.0))
            }
            BoxKind::Replaced(crate::box_tree::ReplacedKind::Image { src, alt }) => {
                match decode_image_data_uri(src) {
                    Some(DecodedImageData::Svg(bytes)) => {
                        let (iw, ih) = types::measure_svg_intrinsic_size(
                            &bytes,
                            &self.usvg_fontdb,
                            (600.0, 300.0),
                        );
                        SpreadPayload::Svg(bytes, alt.clone(), iw.max(1.0), ih.max(1.0))
                    }
                    Some(DecodedImageData::Raster(data, format)) => {
                        let (px_w, px_h) =
                            types::detect_raster_dimensions(&data, format).unwrap_or((1200, 600));
                        SpreadPayload::Raster(
                            data,
                            format,
                            alt.clone(),
                            (px_w as f32 * 0.75).max(1.0),
                            (px_h as f32 * 0.75).max(1.0),
                        )
                    }
                    None => return false,
                }
            }
            _ => return false,
        };

        let page_name = b
            .style
            .page
            .clone()
            .or_else(|| self.current.page_name.clone());

        // Start a fresh verso (even-numbered) facing page so the spread occupies pages (2k, 2k+1).
        if self.current.has_content {
            self.start_new_page(page_name.clone(), false);
        }
        if self.current.page_number % 2 == 1 {
            // Current empty page is odd (recto); leave it blank and advance to the next even (verso) page.
            self.start_new_page(page_name.clone(), false);
        }

        let w = self.current.master.size.width_pt.max(72.0);
        let h = self.current.master.size.height_pt.max(72.0);
        let bleed = self.current.master.bleed_pt.max(0.0);
        let is_rtl_book = self.doc.reading_progression == WritingMode::VerticalRl;

        // Fit artwork across the full 2-page spread width (including outer bleeds when enabled).
        let caption_reserve = if caption.is_some() { 26.0 } else { 0.0 };
        let spread_canvas_w = 2.0 * w + 2.0 * bleed;
        let spread_canvas_h = (h + 2.0 * bleed - caption_reserve).max(48.0);
        let (iw, ih) = match &payload {
            SpreadPayload::Svg(_, _, iw, ih) | SpreadPayload::Raster(_, _, _, iw, ih) => (*iw, *ih),
        };
        let scale = (spread_canvas_w / iw).min(spread_canvas_h / ih);
        let draw_w = (iw * scale).max(1.0);
        let draw_h = (ih * scale).max(1.0);
        let spread_x = -bleed + (spread_canvas_w - draw_w) * 0.5;
        let spread_y = -bleed + (spread_canvas_h - draw_h) * 0.5;

        // Helper emitting one half of the spread clipped cleanly at the spine.
        let emit_half = |page: &mut ActivePage, is_left_page: bool, payload: &SpreadPayload| {
            let clip_rect = if is_left_page {
                RectPt {
                    x: -bleed,
                    y: -bleed,
                    w: w + bleed,
                    h: h + 2.0 * bleed,
                }
            } else {
                RectPt {
                    x: 0.0,
                    y: -bleed,
                    w: w + bleed,
                    h: h + 2.0 * bleed,
                }
            };
            let draw_x = if is_left_page { spread_x } else { spread_x - w };
            let img_rect = RectPt {
                x: draw_x,
                y: spread_y,
                w: draw_w,
                h: draw_h,
            };
            page.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPush {
                    rect: clip_rect,
                    radius_pt: 0.0,
                },
            });
            match payload {
                SpreadPayload::Svg(bytes, alt, _, _) => {
                    page.items.push(TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item: DrawItem::Svg {
                            rect: img_rect,
                            svg_bytes: bytes.clone(),
                        },
                    });
                }
                SpreadPayload::Raster(data, format, alt, _, _) => {
                    page.items.push(TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item: DrawItem::RasterImage {
                            rect: img_rect,
                            data: data.clone(),
                            format: *format,
                        },
                    });
                }
            }
            page.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPop,
            });
            page.has_content = true;
        };

        // Page 2k (first physical page of the spread): Left side for LTR, Right side for RTL vertical-rl.
        let first_is_left = !is_rtl_book;
        emit_half(&mut self.current, first_is_left, &payload);

        // Page 2k+1 (facing page of the spread): opposite side of the spine.
        self.start_new_page(page_name, false);
        emit_half(&mut self.current, !first_is_left, &payload);

        if let Some(cap_text) = caption {
            let cap_fs = (b.style.font_size_pt * 0.85).clamp(7.5, 11.0);
            let cap_paint = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(65, 65, 65));
            let cap_spans = vec![InlineSpan {
                font_family: b.style.font_family.clone(),
                ..InlineSpan::plain_paint(cap_text, cap_fs, false, false, cap_paint)
            }];
            let cap_w = self.current.content_w().max(48.0);
            let cap_lines =
                layout_inline_spans(&cap_spans, cap_w, TextAlign::Center, Some(1.3), self.fonts);
            let cap_y =
                (h - self.current.master.margin_pt.bottom.max(18.0)).max(spread_y + draw_h + 6.0);
            let cap_x = self.current.content_x();
            let mut cur_y = cap_y;
            for line in &cap_lines {
                for run in &line.runs {
                    push_decorated_run(
                        &mut self.current.items,
                        run,
                        cap_x,
                        cur_y,
                        &SemanticTag::Paragraph,
                    );
                }
                cur_y += line.line_height_pt;
            }
        }

        // Subsequent content starts cleanly on the next page without creating a stray trailing blank page.
        self.pending_break = Some(BreakValue::Page);
        true
    }

    pub(super) fn eval_bookmark_label(
        &self,
        b: &LayoutBox,
        raw_expr: &str,
        plain_text: &str,
        prefix: &str,
        suffix: &str,
    ) -> String {
        let mut out = String::new();
        let bytes = raw_expr.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let ch = bytes[i] as char;
            if ch == '"' || ch == '\'' {
                let quote = ch;
                i += 1;
                let mut lit = String::new();
                while i < bytes.len() {
                    let Some(c) = raw_expr[i..].chars().next() else {
                        break;
                    };
                    i += c.len_utf8();
                    if c == '\\' && i < bytes.len() {
                        let Some(esc) = raw_expr[i..].chars().next() else {
                            break;
                        };
                        i += esc.len_utf8();
                        lit.push(esc);
                    } else if c == quote {
                        break;
                    } else {
                        lit.push(c);
                    }
                }
                out.push_str(&lit);
                continue;
            }
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'(' {
                i += 1;
            }
            let ident = raw_expr[start..i].trim().to_ascii_lowercase();
            if i < bytes.len() && bytes[i] == b'(' {
                let open = i;
                let mut depth = 0usize;
                let mut close = None;
                for (off, c) in raw_expr[open..].char_indices() {
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            close = Some(open + off);
                            break;
                        }
                    }
                }
                let Some(end) = close else {
                    break;
                };
                let arg = raw_expr[open + 1..end].trim();
                i = end + 1;
                match ident.as_str() {
                    "content" => match arg.to_ascii_lowercase().as_str() {
                        "" | "text" => out.push_str(plain_text),
                        "before" => out.push_str(prefix),
                        "after" => out.push_str(suffix),
                        "first-letter" => {
                            if let Some(first_ch) = plain_text.chars().next() {
                                out.push(first_ch);
                            }
                        }
                        _ => out.push_str(plain_text),
                    },
                    "attr" => {
                        let attr_name = arg.trim_matches('"').trim_matches('\'');
                        if let Some(nid) = b.dom_node
                            && let Some(val) = self.doc.dom.attr(nid, attr_name)
                        {
                            out.push_str(val);
                        }
                    }
                    _ => {}
                }
            }
        }
        out.trim().to_owned()
    }

    pub(super) fn record_bookmark_if_needed(
        &mut self,
        b: &LayoutBox,
        default_level: Option<u8>,
        plain_title: &str,
        prefix: &str,
        suffix: &str,
        y_pt: f32,
    ) {
        let level = match b.style.bookmark_level() {
            Some(crate::style::BookmarkLevel::None) => return,
            Some(crate::style::BookmarkLevel::Level(lvl)) => lvl,
            None => match default_level {
                Some(lvl) => lvl,
                None => return,
            },
        };
        let title = if let Some(label_expr) = b.style.bookmark_label() {
            self.eval_bookmark_label(b, label_expr, plain_title, prefix, suffix)
        } else {
            format!("{prefix}{plain_title}{suffix}").trim().to_owned()
        };
        if title.is_empty() {
            return;
        }
        let open = b.style.bookmark_state().map(|st| match st {
            crate::style::BookmarkState::Open => true,
            crate::style::BookmarkState::Closed => false,
        });
        self.outlines.push(OutlineEntry {
            level,
            title,
            page_index: self.current.page_number - 1,
            y_pt,
            html_id: b.html_id.clone(),
            open,
        });
    }
}
