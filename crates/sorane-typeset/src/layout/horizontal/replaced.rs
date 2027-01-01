// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal replaced content layout (SVG, raster images, and block MathML).

use crate::{
    box_tree::{LayoutBox, ReplacedKind},
    css::values::LengthPercentage,
    inline::{PaintColor, parse_css_paint_color},
    math::{
        MathEnv, is_block_math_dom, is_block_math_xml, layout_math_display, parse_mathml_dom,
        parse_mathml_xml,
    },
    style::{ComputedStyle, ObjectFit, TextAlign},
};

use crate::layout::{
    Paginator,
    types::{
        DecodedImageData, DrawItem, ImageFormat, RectPt, SemanticTag, TaggedDrawItem,
        compute_cover_or_contain_rect, decode_image_data_uri, detect_raster_dimensions,
        emit_math_box, make_rect_item, measure_svg_intrinsic_size, resolve_horizontal_box_bounds,
    },
};

impl Paginator<'_> {
    pub(in crate::layout) fn layout_replaced(
        &mut self,
        b: &LayoutBox,
        kind: &ReplacedKind,
        indent_pt: f32,
    ) {
        let max_w = (self.effective_content_w() - indent_pt).max(32.0);
        let has_explicit_h = !matches!(b.style.block_size, LengthPercentage::Auto)
            || b.style.max_block_size.is_some();
        let max_h = if has_explicit_h {
            self.current.content_h().max(32.0)
        } else {
            (self.current.content_h() * 0.6).max(32.0)
        };

        match kind {
            ReplacedKind::Svg { xml } => {
                if xml.len() <= crate::svg_compat::MAX_SVG_BYTES {
                    self.place_svg_bytes(xml.as_bytes(), "", &b.style, max_w, max_h, indent_pt);
                }
            }
            ReplacedKind::Image { src, alt } => match decode_image_data_uri(src) {
                Some(DecodedImageData::Svg(bytes)) => {
                    self.place_svg_bytes(&bytes, alt, &b.style, max_w, max_h, indent_pt);
                }
                Some(DecodedImageData::Raster(bytes, format)) => {
                    self.place_raster_bytes(bytes, format, alt, &b.style, max_w, max_h, indent_pt);
                }
                None => {}
            },
            ReplacedKind::MathMl { xml } => {
                self.layout_display_math(b, xml, indent_pt);
            }
        }
    }

    pub(super) fn layout_display_math(&mut self, b: &LayoutBox, xml: &str, indent_pt: f32) {
        let Some(math_node) = b
            .dom_node
            .and_then(|nid| parse_mathml_dom(&self.doc.dom, nid))
            .or_else(|| parse_mathml_xml(xml))
        else {
            return;
        };
        let is_inline_attr = xml.to_ascii_lowercase().contains("display=\"inline\"");
        let display_style = b
            .dom_node
            .map(|nid| is_block_math_dom(&self.doc.dom, nid))
            .unwrap_or_else(|| is_block_math_xml(xml))
            || !is_inline_attr;
        let fs = b.style.font_size_pt.clamp(8.5, 24.0);
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);
        let env = MathEnv {
            base_font_size_pt: fs,
            display_style,
            script_level: 0,
            cramped: false,
            color: paint,
            font_family: b.style.font_family.clone(),
            variant: None,
            background: None,
        };
        let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
        let (box_x, box_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let pad_l = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, Some(box_w))
            .unwrap_or(0.0)
            .max(0.0);
        let pad_r = b
            .style
            .padding
            .inline_end
            .to_pt(fs, 12.0, Some(box_w))
            .unwrap_or(0.0)
            .max(0.0);
        let pad_v = b
            .style
            .padding
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(6.0)
            .max(4.0);
        let pad_b = b
            .style
            .padding
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(pad_v)
            .max(4.0);
        let mt = b
            .style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let mb = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);

        let inner_w = (box_w - pad_l - pad_r).max(24.0);
        let mut math = layout_math_display(&math_node, &env, inner_w, self.fonts);
        if math.width_pt <= 0.0 && math.primitives.is_empty() {
            return;
        }
        if math.width_pt > inner_w {
            math.scale(inner_w / math.width_pt);
        }

        let box_h = math.ascent_pt + math.descent_pt + pad_v + pad_b;
        if mt > 0.0 && self.current.has_content {
            self.current.cursor_y += mt;
        }
        if box_h > self.current.remaining_h() && self.current.has_content {
            self.advance_column_or_page();
        }
        self.update_anchor(b);

        let bg_fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color)
            .filter(|c| c.alpha() > 0);
        let border_w = b
            .style
            .border_width
            .block_start
            .max(b.style.border_width.block_end)
            .max(b.style.border_width.inline_start)
            .max(b.style.border_width.inline_end);
        let stroke = if border_w > 0.0 {
            let bc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(203, 213, 225));
            Some((bc, border_w))
        } else {
            None
        };
        let box_y = self.current.cursor_y;
        let is_visible = b.style.visibility() == crate::style::Visibility::Visible;
        if is_visible && (bg_fill.is_some() || stroke.is_some()) {
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: box_x,
                        y: box_y,
                        w: box_w,
                        h: box_h,
                    },
                    b.style.border_radius_pt,
                    bg_fill,
                    stroke,
                ),
            });
        }

        let draw_x = match b.style.text_align {
            TextAlign::Left | TextAlign::Start if b.style.inline_size != LengthPercentage::Auto => {
                box_x + pad_l
            }
            TextAlign::Left => box_x + pad_l,
            TextAlign::Right | TextAlign::End => box_x + pad_l + (inner_w - math.width_pt).max(0.0),
            _ => box_x + pad_l + ((inner_w - math.width_pt) * 0.5).max(0.0),
        };
        let baseline_y = box_y + pad_v + math.ascent_pt;
        if is_visible {
            emit_math_box(
                &mut self.current.items,
                &math,
                draw_x,
                baseline_y,
                &SemanticTag::Paragraph,
                None,
            );
        }
        self.current.cursor_y += box_h + if mb > 0.0 { mb } else { 4.0 };
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    fn compute_replaced_layout(
        style: &ComputedStyle,
        iw: f32,
        ih: f32,
        avail_w: f32,
        avail_h: f32,
    ) -> (f32, f32, f32, f32, f32) {
        let fs = style.font_size_pt.clamp(6.0, 48.0);
        let safe_iw = iw.max(1.0);
        let safe_ih = ih.max(1.0);
        let aspect = safe_iw / safe_ih;

        let ml_auto = matches!(style.margin.inline_start, LengthPercentage::Auto);
        let mr_auto = matches!(style.margin.inline_end, LengthPercentage::Auto);
        let ml_pt = style
            .margin
            .inline_start
            .to_pt(fs, 12.0, Some(avail_w))
            .unwrap_or(0.0)
            .max(0.0);
        let mr_pt = style
            .margin
            .inline_end
            .to_pt(fs, 12.0, Some(avail_w))
            .unwrap_or(0.0)
            .max(0.0);
        let mt = style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let mb = style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);

        let eff_max_w = style
            .max_inline_size
            .and_then(|lp| lp.to_pt(fs, 12.0, Some(avail_w)))
            .map_or(avail_w, |m| m.min(avail_w))
            .max(1.0);
        let eff_max_h = style
            .max_block_size
            .and_then(|lp| lp.to_pt(fs, 12.0, Some(avail_h)))
            .map_or(avail_h, |m| m.min(avail_h))
            .max(1.0);

        let exp_w = style.inline_size.to_pt(fs, 12.0, Some(avail_w));
        let exp_h = style.block_size.to_pt(fs, 12.0, Some(avail_h));

        let aspect = style.aspect_ratio().unwrap_or(aspect);
        let (mut w, mut h) = match (exp_w, exp_h) {
            (Some(ew), Some(eh)) => match style.object_fit {
                ObjectFit::Contain => {
                    let s = (ew / safe_iw).min(eh / safe_ih);
                    ((safe_iw * s).max(1.0), (safe_ih * s).max(1.0))
                }
                ObjectFit::ScaleDown => {
                    let s = (ew / safe_iw).min(eh / safe_ih).min(1.0);
                    ((safe_iw * s).max(1.0), (safe_ih * s).max(1.0))
                }
                _ => (ew.max(1.0), eh.max(1.0)),
            },
            (Some(ew), None) => (ew.max(1.0), (ew / aspect).max(1.0)),
            (None, Some(eh)) => ((eh * aspect).max(1.0), eh.max(1.0)),
            (None, None) => {
                if style.aspect_ratio().is_some() {
                    let w0 = safe_iw.min(eff_max_w).max(1.0);
                    let h0 = (w0 / aspect).max(1.0);
                    let scale = (eff_max_w / w0).min(eff_max_h / h0).min(1.0);
                    ((w0 * scale).max(1.0), (h0 * scale).max(1.0))
                } else {
                    let scale = (eff_max_w / safe_iw).min(eff_max_h / safe_ih).min(1.0);
                    ((safe_iw * scale).max(1.0), (safe_ih * scale).max(1.0))
                }
            }
        };

        // Clamp into max bounds while keeping aspect ratio.
        let clamp_scale = (eff_max_w / w).min(eff_max_h / h).min(1.0);
        w = (w * clamp_scale).max(1.0);
        h = (h * clamp_scale).max(1.0);

        let x_offset = if ml_auto && mr_auto {
            ((avail_w - w) * 0.5).max(0.0)
        } else if ml_auto {
            (avail_w - w - mr_pt).max(0.0)
        } else if ml_pt > 0.0 || mr_pt > 0.0 {
            ml_pt
        } else {
            ((avail_w - w) * 0.5).max(0.0)
        };
        (x_offset, w, h, mt, mb)
    }

    fn effective_replaced_radius(style: &ComputedStyle) -> f32 {
        if style.border_radii_pt.iter().any(|&r| r > 0.05) {
            style
                .border_radii_pt
                .iter()
                .copied()
                .fold(0.0_f32, f32::max)
        } else {
            style.border_radius_pt.max(0.0)
        }
    }

    fn compute_replaced_draw_rect(
        style: &ComputedStyle,
        frame: RectPt,
        iw: f32,
        ih: f32,
    ) -> (RectPt, bool) {
        match style.object_fit {
            ObjectFit::Cover => (
                compute_cover_or_contain_rect(frame, iw, ih, true, style.object_position()),
                true,
            ),
            ObjectFit::None => {
                let (px, py) =
                    crate::layout::types::parse_object_position_frac(style.object_position());
                let draw = RectPt {
                    x: frame.x + (frame.w - iw) * px,
                    y: frame.y + (frame.h - ih) * py,
                    w: iw.max(1.0),
                    h: ih.max(1.0),
                };
                (draw, true)
            }
            _ => (frame, false),
        }
    }

    /// When a horizontal line grid (`baseline_grid_pt` + `line-snap != none`) is active, snap
    /// the current cursor to a grid row boundary and return `Some((band_top_y, snapped_band_h))`
    /// where `snapped_band_h` is an exact integer multiple of `pitch` (JLREQ §4.3.3).
    fn resolve_snapped_figure_band(&mut self, h: f32, mt: f32, mb: f32) -> Option<(f32, f32)> {
        let pitch = self.baseline_grid_pt.filter(|p| *p >= 4.0)?;
        if self.active_line_snap == crate::style::LineSnap::None {
            return None;
        }
        let origin_y = self.current.content_y();
        let raw_top = if mt > 0.0 && self.current.has_content {
            self.current.cursor_y + mt
        } else {
            self.current.cursor_y
        };
        let row_idx = ((raw_top - origin_y - 0.05) / pitch).ceil().max(0.0);
        let mut band_top = origin_y + row_idx * pitch;
        let needed_span = h + mb.max(0.0);
        let rows = ((needed_span - 0.05) / pitch).ceil().max(1.0);
        let band_h = rows * pitch;
        if band_top - self.current.cursor_y + band_h > self.current.remaining_h() + 0.5
            && self.current.has_content
        {
            self.advance_column_or_page();
            band_top = self.current.content_y();
        }
        Some((band_top, band_h))
    }

    pub(super) fn place_svg_bytes(
        &mut self,
        bytes: &[u8],
        alt: &str,
        style: &ComputedStyle,
        max_w: f32,
        max_h: f32,
        indent_pt: f32,
    ) {
        let (iw, ih) = measure_svg_intrinsic_size(bytes, &self.usvg_fontdb, (240.0, 120.0));
        let (x_off, w, h, mt, mb) = Self::compute_replaced_layout(style, iw, ih, max_w, max_h);

        let snapped = self.resolve_snapped_figure_band(h, mt, mb);
        let y = if let Some((band_top, band_h)) = snapped {
            band_top + (band_h - h).max(0.0) * 0.5
        } else {
            if mt > 0.0 && self.current.has_content {
                self.current.cursor_y += mt;
            }
            if h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            self.current.cursor_y
        };
        let x = self.current.content_x() + indent_pt + x_off;
        if style.visibility() == crate::style::Visibility::Visible {
            let fs = style.font_size_pt.clamp(6.0, 48.0);
            let frame = RectPt { x, y, w, h };
            let radius_pt = Self::effective_replaced_radius(style);
            let (draw_rect, fit_clips) = Self::compute_replaced_draw_rect(style, frame, iw, ih);
            let needs_clip = fit_clips || radius_pt > 0.05;
            let clip_path = style
                .clip_path()
                .and_then(|raw| crate::layout::types::parse_css_clip_path(raw, frame, fs));
            let blend_mode = style.mix_blend_mode();
            let has_blend = blend_mode != crate::style::BlendMode::Normal;
            if has_blend {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePush { mode: blend_mode },
                });
            }
            if let Some((commands, even_odd)) = clip_path.clone() {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPathPush { commands, even_odd },
                });
            }
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPush {
                        rect: frame,
                        radius_pt,
                    },
                });
            }
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Figure {
                    alt: alt.to_owned(),
                },
                item: DrawItem::Svg {
                    rect: draw_rect,
                    svg_bytes: bytes.to_vec(),
                },
            });
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            if clip_path.is_some() {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            if has_blend {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePop,
                });
            }
        }
        if let Some((band_top, band_h)) = snapped {
            self.current.cursor_y = band_top + band_h;
        } else {
            self.current.cursor_y += h + if mb > 0.0 { mb } else { 6.0 };
        }
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_raster_bytes(
        &mut self,
        data: Vec<u8>,
        format: ImageFormat,
        alt: &str,
        style: &ComputedStyle,
        max_w: f32,
        max_h: f32,
        indent_pt: f32,
    ) {
        let (iw, ih) = if let Some((pw, ph)) = detect_raster_dimensions(&data, format) {
            ((pw as f32) * 0.75, (ph as f32) * 0.75)
        } else {
            let iw = max_w.min(320.0);
            (iw, (iw * 0.6).min(max_h))
        };
        let (x_off, w, h, mt, mb) = Self::compute_replaced_layout(style, iw, ih, max_w, max_h);
        let snapped = self.resolve_snapped_figure_band(h, mt, mb);
        let y = if let Some((band_top, band_h)) = snapped {
            band_top + (band_h - h).max(0.0) * 0.5
        } else {
            if mt > 0.0 && self.current.has_content {
                self.current.cursor_y += mt;
            }
            if h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            self.current.cursor_y
        };
        let x = self.current.content_x() + indent_pt + x_off;
        if style.visibility() == crate::style::Visibility::Visible {
            let fs = style.font_size_pt.clamp(6.0, 48.0);
            let frame = RectPt { x, y, w, h };
            let radius_pt = Self::effective_replaced_radius(style);
            let (draw_rect, fit_clips) = Self::compute_replaced_draw_rect(style, frame, iw, ih);
            let needs_clip = fit_clips || radius_pt > 0.05;
            let clip_path = style
                .clip_path()
                .and_then(|raw| crate::layout::types::parse_css_clip_path(raw, frame, fs));
            let blend_mode = style.mix_blend_mode();
            let has_blend = blend_mode != crate::style::BlendMode::Normal;
            if has_blend {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePush { mode: blend_mode },
                });
            }
            if let Some((commands, even_odd)) = clip_path.clone() {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPathPush { commands, even_odd },
                });
            }
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPush {
                        rect: frame,
                        radius_pt,
                    },
                });
            }
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Figure {
                    alt: alt.to_owned(),
                },
                item: DrawItem::RasterImage {
                    rect: draw_rect,
                    data,
                    format,
                },
            });
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            if clip_path.is_some() {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            if has_blend {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePop,
                });
            }
        }
        if let Some((band_top, band_h)) = snapped {
            self.current.cursor_y = band_top + band_h;
        } else {
            self.current.cursor_y += h + if mb > 0.0 { mb } else { 6.0 };
        }
        self.current.has_content = true;
        self.current.mark_col_progress();
    }
}
