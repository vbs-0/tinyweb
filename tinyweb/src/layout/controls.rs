//! Replaced boxes: images, placeholders (iframe, video, canvas, svg) and form controls. Sizes are
//! border-box; drawing puts the decoration first and the content inside it.

use super::block::*;
use super::boxes::{BoxId, BoxKind};
use super::inline::{ascent_descent, font_px, leaded, line_height_px};
use super::*;
use crate::dom::NodeId;
use crate::style::Style;
use crate::values::Length;
use alloc::string::ToString;

/// What the user is doing to the page, which layout reads to draw focus and carets.
#[derive(Default, Clone)]
pub struct Interaction {
    pub focus: Option<NodeId>,
    /// Caret position as a character index into the focused control's value.
    pub caret: usize,
    /// Selected characters of the focused control, `(start, end)` with `start < end`.
    pub selection: Option<(usize, usize)>,
    pub hover: Option<NodeId>,
    pub active: Option<NodeId>,
}

fn is_text_like(kind: &str) -> bool {
    !matches!(kind, "checkbox" | "radio" | "submit" | "button" | "reset" | "image" | "range" | "color" | "file" | "hidden")
}

impl<'a, 'b> Cx<'a, 'b> {
    fn control_type(&self, id: BoxId) -> String {
        let node = self.tree.boxes[id].node.unwrap_or(0);
        match self.dom.tag(node) {
            Some("input") => self.dom.attr(node, "type").unwrap_or("text").to_ascii_lowercase(),
            Some(other) => other.to_string(),
            None => String::new(),
        }
    }

    fn label_of(&self, id: BoxId) -> String {
        let node = self.tree.boxes[id].node.unwrap_or(0);
        let dom = self.dom;
        match self.control_type(id).as_str() {
            "submit" => dom.attr(node, "value").filter(|v| !v.is_empty()).unwrap_or("Submit").to_string(),
            "reset" => dom.attr(node, "value").filter(|v| !v.is_empty()).unwrap_or("Reset").to_string(),
            "button" => dom.attr(node, "value").unwrap_or("").to_string(),
            "password" => "\u{2022}".repeat(dom.value(node).chars().count()),
            "select" => dom.selected_option(node).map(|o| dom.option_label(o)).unwrap_or_default(),
            "file" => "Choose File".to_string(),
            _ => dom.value(node),
        }
    }

    /// Border-box `(width, height, baseline offset from the top)` of an image, placeholder or control.
    pub fn replaced_metrics(&mut self, id: BoxId, avail: i32) -> (i32, i32, Option<i32>) {
        let s = self.st(id);
        let kind = self.kind(id);
        let (ex, ev) = self.extras(s, avail);
        match kind {
            BoxKind::Image => {
                let (w, h) = self.image_content_size(id, avail);
                (w + ex, h + ev, None)
            }
            BoxKind::Placeholder => {
                let node = self.tree.boxes[id].node.unwrap_or(0);
                let tag = self.dom.tag(node).unwrap_or("");
                let (mut dw, mut dh) = if matches!(tag, "progress" | "meter") { (160, 16) } else { (300, 150) };
                if tag == "svg" {
                    if let Some(vb) = self.dom.attr(node, "viewbox") {
                        let n: alloc::vec::Vec<f32> = vb.split(|c: char| c == ' ' || c == ',').filter_map(|p| p.parse().ok()).collect();
                        if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
                            dh = px(dw as f32 * n[3] / n[2]);
                        }
                    }
                }
                let spec_w = if s.width.is_auto() || (s.width.has_percent() && avail == 0) { None } else { Some(len(s.width, avail)) };
                let spec_h = if s.height.is_auto() || s.height.has_percent() { None } else { Some(len(s.height, 0)) };
                match (spec_w, spec_h) {
                    (Some(w), Some(h)) => (w + ex, h + ev, None),
                    (Some(w), None) => (w + ex, px(w as f32 * dh as f32 / dw as f32).max(1) + ev, None),
                    (None, Some(h)) => (px(h as f32 * dw as f32 / dh as f32).max(1) + ex, h + ev, None),
                    _ => (dw + ex, dh + ev, None),
                }
            }
            _ => self.control_metrics(id, avail),
        }
    }

    fn image_content_size(&mut self, id: BoxId, avail: i32) -> (i32, i32) {
        let s = self.st(id);
        let src = self.tree.boxes[id].src.clone().unwrap_or_default();
        if !src.is_empty() {
            self.note_image(&src);
        }
        let natural = if src.is_empty() { None } else { self.res.image_size(&src) };
        let alt = self.tree.boxes[id].node.and_then(|n| self.dom.attr(n, "alt")).unwrap_or("").len() as i32;
        let size = font_px(s);
        let wspec = if s.width.is_auto() || (s.width.has_percent() && avail == 0) { None } else { Some(len(s.width, avail)) };
        let hspec = if s.height.is_auto() || s.height.has_percent() { None } else { Some(len(s.height, 0)) };
        let ratio = natural.map(|(w, h)| (w.max(1), h.max(1))).or_else(|| s.aspect_ratio.map(|r| (px(r * 1000.0).max(1), 1000)));
        let (mut w, mut h) = match (wspec, hspec, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((rw, rh))) => (w, (w * rh / rw).max(if w > 0 { 1 } else { 0 })),
            (None, Some(h), Some((rw, rh))) => ((h * rw / rh).max(if h > 0 { 1 } else { 0 }), h),
            (None, None, Some((rw, rh))) if natural.is_some() => (rw, rh),
            (Some(w), None, None) => (w, if alt > 0 { size + 8 } else { w }),
            (None, Some(h), None) => (if alt > 0 { (alt * cell_width(size) + 8).max(24) } else { h }, h),
            _ => {
                if alt > 0 { ((alt * cell_width(size) + 8).max(24), size + 8) } else if src.is_empty() { (0, 0) } else { (24, 24) }
            }
        };
        let cap = |l: Length, base: i32| -> Option<i32> { if l.is_auto() || l.is_content_keyword() || (l.has_percent() && base == 0) { None } else { Some(len(l, base)) } };
        if let Some(max) = cap(s.max_width, avail) {
            if w > max {
                if hspec.is_none() && w > 0 {
                    h = h * max / w;
                }
                w = max;
            }
        }
        if let Some(max) = cap(s.max_height, 0) {
            if h > max {
                if wspec.is_none() && h > 0 {
                    w = w * max / h;
                }
                h = max;
            }
        }
        if let Some(min) = cap(s.min_width, avail) {
            w = w.max(min);
        }
        if let Some(min) = cap(s.min_height, 0) {
            h = h.max(min);
        }
        (w.max(0), h.max(0))
    }

    fn control_metrics(&mut self, id: BoxId, avail: i32) -> (i32, i32, Option<i32>) {
        let s = self.st(id);
        let node = self.tree.boxes[id].node.unwrap_or(0);
        let (ex, ev) = self.extras(s, avail);
        let kind = self.control_type(id);
        let size = font_px(s);
        let lh = line_height_px(self, s);
        let (asc, desc) = ascent_descent(self, s);
        let (ba, _) = leaded(asc, desc, lh);
        let p = self.padding(s, avail);
        let b = Self::border(s);
        let char_w = self.measure_plain("0", s).max(1);
        let (mut w, mut h) = match kind.as_str() {
            "checkbox" | "radio" => (13, 13),
            "range" => (129, 16),
            "color" => (50, 27),
            "submit" | "reset" | "button" | "file" => {
                let label = self.label_of(id);
                (self.measure_plain(&label, s) + ex, lh + ev)
            }
            "select" => {
                let widest = self.dom.options(node).iter().map(|&o| self.measure_plain(&self.dom.option_label(o), s)).max().unwrap_or(char_w * 4);
                (widest + 22 + ex, lh * self.dom.attr(node, "size").and_then(|v| v.parse::<i32>().ok()).filter(|&n| n > 1).unwrap_or(1) + ev)
            }
            "textarea" => {
                let cols = self.dom.attr(node, "cols").and_then(|v| v.parse::<i32>().ok()).unwrap_or(20).clamp(1, 200);
                let rows = self.dom.attr(node, "rows").and_then(|v| v.parse::<i32>().ok()).unwrap_or(2).clamp(1, 100);
                (cols * char_w + ex + 15, rows * lh + ev)
            }
            _ => {
                let chars = s.vars.get("--size").and_then(|v| v.trim().parse::<i32>().ok()).filter(|&n| n > 0).unwrap_or(20);
                (chars * char_w + ex, lh + ev)
            }
        };
        let adjust = |v: i32, extra: i32| if s.border_box { v } else { v + extra };
        if !s.width.is_auto() && !(s.width.has_percent() && avail == 0) && !s.width.is_content_keyword() {
            w = adjust(len(s.width, avail), ex);
        }
        if !s.height.is_auto() && !s.height.has_percent() && !s.height.is_content_keyword() {
            h = adjust(len(s.height, 0), ev);
        }
        if !s.max_width.is_auto() && !s.max_width.is_content_keyword() && !(s.max_width.has_percent() && avail == 0) {
            w = w.min(adjust(len(s.max_width, avail), ex));
        }
        if !s.min_width.is_auto() && !s.min_width.is_content_keyword() && !(s.min_width.has_percent() && avail == 0) {
            w = w.max(adjust(len(s.min_width, avail), ex));
        }
        let baseline = if kind == "textarea" { None } else { Some((p[0] + b[0] + ba).min(h)) };
        let _ = size;
        (w.max(0), h.max(0), baseline)
    }

    /// An image, placeholder or control as its own box (a float or positioned box).
    pub fn replaced_at(&mut self, id: BoxId, x: i32, y: i32, border_w: i32, forced_h: Option<i32>) -> (i32, Option<i32>) {
        let (w, h, bl) = self.replaced_metrics(id, border_w);
        let _ = border_w;
        let h = forced_h.unwrap_or(h);
        self.draw_replaced(id, x, y, w, h);
        (h, bl)
    }

    pub fn draw_replaced(&mut self, id: BoxId, x: i32, y: i32, w: i32, h: i32) {
        if self.dry > 0 {
            return;
        }
        let s = self.st(id);
        let node = self.tree.boxes[id].node;
        let r = Rect { x, y, w, h };
        if let Some(n) = node {
            self.buf.rects.push(NodeRect { node: n, x, y, w, h });
        }
        if !s.visible {
            return;
        }
        let kind = self.kind(id);
        let faded = self.alpha;
        if s.opacity != 255 {
            self.alpha = (u32::from(self.alpha) * u32::from(s.opacity) / 255) as u8;
        }
        if kind != BoxKind::Control || !matches!(self.control_type(id).as_str(), "checkbox" | "radio") {
            self.emit_decor(id, r);
        }
        let p = self.padding(s, w);
        let b = Self::border(s);
        let (ix, iy) = (x + p[3] + b[3], y + p[0] + b[0]);
        let (iw, ih) = ((w - p[1] - p[3] - b[1] - b[3]).max(0), (h - p[0] - p[2] - b[0] - b[2]).max(0));
        match kind {
            BoxKind::Image => {
                let src = self.tree.boxes[id].src.clone().unwrap_or_default();
                let alt = node.and_then(|n| self.dom.attr(n, "alt")).unwrap_or("").to_string();
                let radius = self.radii(s, w, h)[0];
                self.emit(Item::Image { x: ix, y: iy, w: iw, h: ih, src, alt, fit: s.object_fit, alpha: 255, radius });
            }
            BoxKind::Placeholder => {
                if let Some(src) = self.tree.boxes[id].src.clone() {
                    self.note_image(&src);
                    self.emit(Item::Image { x: ix, y: iy, w: iw, h: ih, src, alt: String::new(), fit: crate::style::ObjectFit::Cover, alpha: 255, radius: 0 });
                }
            }
            _ => self.draw_control(id, r),
        }
        self.alpha = faded;
    }

    fn text_item(&mut self, x: i32, y: i32, text: &str, s: &Style, color: u32) -> i32 {
        let w = self.measure_plain(text, s);
        let text = self.generated_text(text.to_string());
        self.emit(Item::Text { x, y, w, text, size: font_px(s), color, bold: s.bold, italic: false, mono: s.mono, underline: false, strike: false, transform: crate::style::Transform::None, preformatted: false, spacing: 0 });
        w
    }

    fn draw_control(&mut self, id: BoxId, r: Rect) {
        let s = self.st(id);
        let node = self.tree.boxes[id].node.unwrap_or(0);
        let kind = self.control_type(id);
        let disabled = self.dom.has_attr(node, "disabled");
        let color = if disabled { 0xff6d_6d6d } else { s.color };
        let p = self.padding(s, r.w);
        let b = Self::border(s);
        let (asc, desc) = ascent_descent(self, s);
        let lh = line_height_px(self, s);
        let (ba, _) = leaded(asc, desc, lh);
        let focused = self.input.interaction.focus == Some(node);
        let content = Rect { x: r.x + p[3] + b[3], y: r.y + p[0] + b[0], w: (r.w - p[1] - p[3] - b[1] - b[3]).max(0), h: (r.h - p[0] - p[2] - b[0] - b[2]).max(0) };
        match kind.as_str() {
            "checkbox" | "radio" => {
                let checked = self.dom.checked(node);
                let round = kind == "radio";
                let radius = if round { [r.w / 2; 4] } else { [2; 4] };
                let (fill, edge) = if checked { (0xff0b_57d0, 0xff0b_57d0) } else { (0xffff_ffff, if disabled { 0xffbb_bbbb } else { 0xff76_7676 }) };
                self.emit(Item::Round { x: r.x, y: r.y, w: r.w, h: r.h, radius, color: fill });
                if !checked {
                    self.emit(Item::Ring { x: r.x, y: r.y, w: r.w, h: r.h, radius, width: [1; 4], color: [edge; 4] });
                } else if round {
                    self.emit(Item::Round { x: r.x + 4, y: r.y + 4, w: r.w - 8, h: r.h - 8, radius: [(r.w - 8) / 2; 4], color: 0xffff_ffff });
                } else {
                    self.rect(r.x + 3, r.y + 6, 3, 2, 0xffff_ffff);
                    self.rect(r.x + 5, r.y + 7, 2, 2, 0xffff_ffff);
                    self.rect(r.x + 6, r.y + 3, 2, 6, 0xffff_ffff);
                    self.rect(r.x + 8, r.y + 2, 2, 5, 0xffff_ffff);
                }
                if focused {
                    self.emit(Item::Ring { x: r.x - 2, y: r.y - 2, w: r.w + 4, h: r.h + 4, radius: [radius[0] + 2; 4], width: [2; 4], color: [0xff10_10ff & 0xff00_7bff | 0xff00_0000; 4] });
                }
            }
            "range" => {
                self.rect(r.x, r.y + r.h / 2 - 2, r.w, 4, 0xffcc_cccc);
                self.emit(Item::Round { x: r.x + r.w / 2 - 7, y: r.y + r.h / 2 - 7, w: 14, h: 14, radius: [7; 4], color: 0xff0b_57d0 });
            }
            "color" => {
                let c = parse_attr_color(self.dom.value(node).as_str());
                self.rect(r.x + 4, r.y + 4, r.w - 8, r.h - 8, c);
            }
            "submit" | "button" | "reset" | "file" => {
                let label = self.label_of(id);
                let w = self.measure_plain(&label, s);
                self.text_item(content.x + (content.w - w).max(0) / 2, content.y + (content.h - lh) / 2 + (ba - asc), &label, s, color);
                if focused {
                    self.emit(Item::Ring { x: r.x - 1, y: r.y - 1, w: r.w + 2, h: r.h + 2, radius: self.radii(s, r.w, r.h), width: [2; 4], color: [0xff10_6dff; 4] });
                }
            }
            "select" => {
                let label = self.label_of(id);
                self.emit(Item::ClipPush { x: content.x, y: content.y, w: (content.w - 16).max(0), h: content.h, radius: [0; 4] });
                self.text_item(content.x, content.y + (ba - asc), &label, s, color);
                self.emit(Item::ClipPop);
                let (ax, ay) = (r.x + r.w - b[1] - 14, r.y + r.h / 2 - 2);
                for i in 0..4 {
                    self.rect(ax + i, ay + i, 9 - 2 * i, 1, color);
                }
                if focused {
                    self.emit(Item::Ring { x: r.x - 1, y: r.y - 1, w: r.w + 2, h: r.h + 2, radius: [2; 4], width: [2; 4], color: [0xff10_6dff; 4] });
                }
            }
            "textarea" => {
                let value = self.dom.value(node);
                let char_w = self.measure_plain("0", s).max(1);
                let per_line = ((content.w - 15) / char_w).max(1) as usize;
                let mut lines: alloc::vec::Vec<String> = alloc::vec::Vec::new();
                for raw in value.split('\n') {
                    let chars: alloc::vec::Vec<char> = raw.chars().collect();
                    if chars.is_empty() {
                        lines.push(String::new());
                    }
                    for chunk in chars.chunks(per_line) {
                        lines.push(chunk.iter().collect());
                    }
                }
                self.emit(Item::ClipPush { x: content.x, y: content.y, w: content.w, h: content.h, radius: [0; 4] });
                let show_placeholder = value.is_empty() && self.dom.attr(node, "placeholder").is_some();
                if show_placeholder {
                    let ph = self.dom.attr(node, "placeholder").unwrap_or("").to_string();
                    self.text_item(content.x, content.y + (ba - asc), &ph, s, 0xff75_7575);
                }
                let mut caret = (0usize, 0usize);
                let mut consumed = 0usize;
                for (n, line) in lines.iter().enumerate() {
                    let count = line.chars().count();
                    if focused && self.input.interaction.caret >= consumed && self.input.interaction.caret <= consumed + count && caret == (0, 0) && n >= caret.0 {
                        caret = (n, self.input.interaction.caret - consumed);
                    }
                    consumed += count + 1;
                    if !line.is_empty() && !show_placeholder {
                        self.text_item(content.x, content.y + n as i32 * lh + (ba - asc), line, s, color);
                    }
                }
                self.emit(Item::ClipPop);
                if focused {
                    let cx = content.x + caret.1 as i32 * char_w;
                    let cy = content.y + caret.0 as i32 * lh;
                    self.rect(cx, cy, 1, lh, 0xff00_0000);
                    self.caret = Some((cx, cy, lh));
                }
            }
            _ if is_text_like(&kind) => {
                let value = self.dom.value(node);
                let placeholder = value.is_empty();
                let shown = if placeholder { self.dom.attr(node, "placeholder").unwrap_or("").to_string() } else { self.label_of(id) };
                let color = if placeholder { 0xff75_7575 } else { color };
                let caret_chars = if focused { self.input.interaction.caret.min(shown.chars().count()) } else { 0 };
                let prefix: String = shown.chars().take(caret_chars).collect();
                let caret_x = if placeholder { 0 } else { self.measure_plain(&prefix, s) };
                let overflow = (caret_x + 2 - content.w).max(0);
                self.emit(Item::ClipPush { x: content.x, y: content.y, w: content.w, h: content.h, radius: [0; 4] });
                if let (true, Some((a, z))) = (focused && !placeholder, self.input.interaction.selection) {
                    let before: String = shown.chars().take(a).collect();
                    let inside: String = shown.chars().skip(a).take(z - a).collect();
                    let (sx, sw) = (self.measure_plain(&before, s), self.measure_plain(&inside, s));
                    self.rect(content.x + sx - overflow, content.y + (content.h - lh) / 2, sw, lh, 0x66_3584e4);
                }
                if !shown.is_empty() {
                    self.text_item(content.x - overflow, content.y + (content.h - lh) / 2 + (ba - asc), &shown, s, color);
                }
                self.emit(Item::ClipPop);
                if focused {
                    let cx = content.x + caret_x - overflow;
                    let cy = content.y + (content.h - lh) / 2;
                    self.rect(cx, cy, 1, lh, 0xff00_0000);
                    self.caret = Some((cx, cy, lh));
                    self.emit(Item::Ring { x: r.x - 1, y: r.y - 1, w: r.w + 2, h: r.h + 2, radius: [2; 4], width: [2; 4], color: [0xff10_6dff; 4] });
                }
            }
            _ => {}
        }
    }
}

fn parse_attr_color(value: &str) -> u32 {
    crate::values::parse_color(value).unwrap_or(0xff00_0000)
}
