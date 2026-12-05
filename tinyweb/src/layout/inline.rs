//! Inline formatting: text is cut into atoms, atoms are broken into line boxes beside floats, and
//! each line is aligned on baselines. Inline elements keep their backgrounds and borders across
//! line breaks. The same atoms give the min- and max-content widths that shrink-to-fit sizing needs.

use super::block::*;
use super::boxes::{BoxId, BoxKind};
use super::*;
use crate::style::{Align, Display, LineHeight, Style, VAlign, WhiteSpace};
use crate::text::{for_each_display_char, Face};
use crate::values::Length;
use alloc::string::ToString;

pub(super) fn font_px(s: &Style) -> i32 {
    px(s.font_size).max(1)
}

pub(super) fn face(s: &Style) -> Face {
    Face::pick(s.bold, s.mono)
}

/// Ascent and descent (both positive) of the style's font in pixels.
pub(super) fn ascent_descent(cx: &Cx, s: &Style) -> (i32, i32) {
    let size = font_px(s);
    if cx.fonts.has_fonts() {
        if let Some((a, d, _)) = cx.fonts.vertical(size, face(s)) {
            return (a.max(1), (-d).max(0));
        }
    }
    let a = (size * 4 + 4) / 5;
    (a, size - a)
}

pub(super) fn line_height_px(cx: &Cx, s: &Style) -> i32 {
    let size = font_px(s);
    match s.line_height {
        LineHeight::Normal => {
            if cx.fonts.has_fonts() {
                if let Some((_, _, nl)) = cx.fonts.vertical(size, face(s)) {
                    return nl.max(1);
                }
            }
            size + (size + 3) / 4
        }
        LineHeight::Factor(f) => px(size as f32 * f).max(1),
        LineHeight::Px(v) => px(v).max(1),
    }
}

/// The extents above and below the baseline of an inline box with this font and line height.
pub(super) fn leaded(asc: i32, desc: i32, lh: i32) -> (i32, i32) {
    let lead = lh - (asc + desc);
    let top = lead.div_euclid(2);
    (asc + top, desc + (lead - top))
}

#[derive(Clone)]
pub(super) enum AKind {
    Word(TextRef),
    Space,
    Break,
    Image,
    Control,
    Placeholder,
    /// An inline-block, inline-flex, inline-grid or inline-table laid out at its place in the line.
    Block { bw: i32, bh: i32, ml: i32, mt: i32 },
    Float,
    Abs,
    Open,
    Close,
}

#[derive(Clone)]
pub(super) struct Atom {
    pub kind: AKind,
    pub w: i32,
    pub asc: i32,
    pub desc: i32,
    pub bid: BoxId,
    pub link: Option<NodeId>,
    pub up: i32,
    pub valign: VAlign,
    /// Narrowest this atom can be (for min-content sizing).
    pub minw: i32,
    /// Border-box size and margin offsets of a replaced atom.
    pub ew: i32,
    pub eh: i32,
    pub ml: i32,
    pub mt: i32,
}

impl Atom {
    fn is_content(&self) -> bool {
        matches!(self.kind, AKind::Word(_) | AKind::Image | AKind::Control | AKind::Placeholder | AKind::Block { .. })
    }
    fn is_atomic(&self) -> bool {
        matches!(self.kind, AKind::Image | AKind::Control | AKind::Placeholder | AKind::Block { .. })
    }
}

struct Col {
    avail: i32,
    sizing: bool,
}

fn breakable(prev: &AKind, cur: &AKind) -> bool {
    let atomic = |k: &AKind| matches!(k, AKind::Image | AKind::Control | AKind::Placeholder | AKind::Block { .. });
    matches!(prev, AKind::Space) || atomic(prev) || atomic(cur)
}

impl<'a, 'b> Cx<'a, 'b> {
    pub fn measure_text(&self, text: &str, s: &Style, preformatted: bool) -> i32 {
        let size = font_px(s);
        let mut chars = 0;
        let width = if self.fonts.has_fonts() {
            self.fonts.measure_display(text, size, face(s), s.transform, preformatted)
        } else {
            None
        };
        let base = match width {
            Some(w) => w,
            None => {
                let mut count = 0;
                for_each_display_char(text, s.transform, preformatted, |_| count += 1);
                count * cell_width(size)
            }
        };
        if s.letter_spacing != 0.0 {
            for_each_display_char(text, s.transform, preformatted, |_| chars += 1);
        }
        (base + chars * px(s.letter_spacing)).max(if text.is_empty() { 0 } else { 1 })
    }

    /// Width of a label drawn exactly as stored: no whitespace expansion or case transform.
    pub fn measure_plain(&self, text: &str, s: &Style) -> i32 {
        let size = font_px(s);
        if self.fonts.has_fonts() {
            if let Some(w) = self.fonts.measure(text, size, face(s)) {
                return w.max(1);
            }
        }
        (text.chars().count() as i32 * cell_width(size)).max(1)
    }

    pub fn generated_text(&mut self, text: String) -> TextRef {
        if self.dry > 0 {
            return TextRef::Generated(0);
        }
        let index = self.generated.len() as u32;
        self.generated.push(text);
        TextRef::Generated(index)
    }

    // ---- collecting atoms ---------------------------------------------------------------------

    fn strut(&self, id: BoxId) -> (i32, i32) {
        let s = self.st(id);
        let (a, d) = ascent_descent(self, s);
        leaded(a, d, line_height_px(self, s))
    }

    fn collect_all(&mut self, kids: &[BoxId], col: &Col, container: BoxId) -> Vec<Atom> {
        let mut out = Vec::new();
        let _ = container;
        for &kid in kids {
            self.collect(kid, 0, VAlign::Baseline, col, &mut out);
        }
        out
    }

    fn atom(&self, kind: AKind, w: i32, asc: i32, desc: i32, bid: BoxId, up: i32, valign: VAlign) -> Atom {
        Atom { kind, w, asc, desc, bid, link: self.tree.boxes[bid].link, up, valign, minw: w, ew: 0, eh: 0, ml: 0, mt: 0 }
    }

    fn collect(&mut self, id: BoxId, up: i32, va: VAlign, col: &Col, out: &mut Vec<Atom>) {
        let tree = self.tree;
        let b = &tree.boxes[id];
        let s = self.st(id);
        if tree.is_out_of_flow(id) {
            out.push(self.atom(AKind::Abs, 0, 0, 0, id, up, va));
            return;
        }
        if tree.is_float(id) {
            let (min, max) = self.outer_intrinsic(id);
            let mut a = self.atom(AKind::Float, max, 0, 0, id, up, va);
            a.minw = min;
            out.push(a);
            return;
        }
        match b.kind {
            BoxKind::Text => self.text_atoms(id, up, va, col, out),
            BoxKind::Break => {
                let (a, d) = self.strut(id);
                out.push(self.atom(AKind::Break, 0, a, d, id, up, va));
            }
            BoxKind::Image | BoxKind::Placeholder | BoxKind::Control => {
                let (w, h, baseline) = self.replaced_metrics(id, col.avail);
                let m = self.margins(s, col.avail);
                let (kind, base) = match b.kind {
                    BoxKind::Image => (AKind::Image, h),
                    BoxKind::Control => (AKind::Control, baseline.unwrap_or(h)),
                    _ => (AKind::Placeholder, h),
                };
                let mut a = self.atom(kind, w + m[1] + m[3], base + m[0], (h - base) + m[2], id, up, if s.vertical_align == VAlign::Baseline { va } else { s.vertical_align });
                a.minw = if s.width.has_percent() { 0 } else { a.w };
                (a.ew, a.eh, a.ml, a.mt) = (w, h, m[3], m[0]);
                out.push(a);
            }
            BoxKind::Inline => {
                let m = self.margins(s, col.avail);
                let p = self.padding(s, col.avail);
                let bd = Self::border(s);
                let (a, d) = self.strut(id);
                let (shift, own_va) = vertical_shift(s);
                let (up, va) = (up + shift, if own_va == VAlign::Baseline { va } else { own_va });
                let left = m[3] + p[3] + bd[3];
                let right = m[1] + p[1] + bd[1];
                out.push(self.atom(AKind::Open, left, a, d, id, up, va));
                for &kid in &b.children {
                    self.collect(kid, up, va, col, out);
                }
                out.push(self.atom(AKind::Close, right, a, d, id, up, va));
            }
            BoxKind::InlineBlock | BoxKind::InlineFlex | BoxKind::InlineGrid | BoxKind::InlineTable => {
                let m = self.margins(s, col.avail);
                let (ex, ev) = self.extras(s, col.avail);
                if col.sizing {
                    let (min, max) = self.outer_intrinsic(id);
                    let mut a = self.atom(AKind::Block { bw: max, bh: 0, ml: 0, mt: 0 }, max, 0, 0, id, up, va);
                    a.minw = min;
                    out.push(a);
                    return;
                }
                let kind = b.kind;
                let (bw, content_h, base) = if kind == BoxKind::InlineTable {
                    let bw = self.table_width(id, col.avail);
                    let (h, bl) = self.measure_table(id, bw);
                    (bw, h, bl)
                } else {
                    let (cw, _, _) = self.block_width(id, (col.avail - m[1].max(0) - m[3].max(0)).max(0), false);
                    let (h, bl) = self.measure(id, cw);
                    (cw + ex, h, bl)
                };
                let used_h = if kind == BoxKind::InlineTable { content_h } else { self.used_height(s, content_h, col.avail, None, ev) + ev };
                let bl_from_top = if s.is_clipped() { None } else { base.map(|bl| bl + Self::border(s)[0] + self.padding(s, col.avail)[0]) };
                let from_top = bl_from_top.unwrap_or(used_h);
                let mut a = self.atom(AKind::Block { bw, bh: used_h, ml: m[3], mt: m[0] }, bw + m[1] + m[3], from_top + m[0], (used_h - from_top) + m[2], id, up, if s.vertical_align == VAlign::Baseline { va } else { s.vertical_align });
                a.minw = a.w;
                out.push(a);
            }
            _ => {}
        }
    }

    fn text_atoms(&mut self, id: BoxId, up: i32, va: VAlign, col: &Col, out: &mut Vec<Atom>) {
        let dom = self.dom;
        let tree = self.tree;
        let b = &tree.boxes[id];
        let s = self.st(id);
        let (text, node): (&str, Option<NodeId>) = match (b.node, &b.text) {
            (Some(n), None) => (dom.text(n).unwrap_or(""), Some(n)),
            (_, Some(t)) => (t.as_str(), None),
            _ => return,
        };
        if text.is_empty() {
            return;
        }
        let (a, d) = self.strut(id);
        let sizing = col.sizing;
        let preserve = s.white_space.keeps_spaces();
        let space_w = self.measure_text(" ", s, false) + px(s.word_spacing);
        let make_ref = |this: &mut Self, start: usize, end: usize| -> TextRef {
            match node {
                Some(n) => TextRef::Dom { node: n, start: start as u32, end: end as u32 },
                None if sizing => TextRef::Generated(0),
                None => this.generated_text(text[start..end].to_string()),
            }
        };
        let mut push_word = |this: &mut Self, start: usize, end: usize, out: &mut Vec<Atom>| {
            let slice = &text[start..end];
            let w = this.measure_text(slice, s, preserve);
            if s.break_words && !sizing && col.avail > 0 && w > col.avail {
                let mut chunk_start = start;
                let mut acc = 0;
                let mut last = start;
                for (i, c) in slice.char_indices() {
                    let cw = this.measure_text(&slice[i..i + c.len_utf8()], s, preserve);
                    if acc + cw > col.avail && i > chunk_start - start {
                        let r = make_ref(this, chunk_start, start + i);
                        out.push(this.atom(AKind::Word(r), acc, a, d, id, up, va));
                        chunk_start = start + i;
                        acc = 0;
                    }
                    acc += cw;
                    last = start + i + c.len_utf8();
                }
                if chunk_start < last {
                    let r = make_ref(this, chunk_start, last);
                    out.push(this.atom(AKind::Word(r), acc, a, d, id, up, va));
                }
                return;
            }
            let r = make_ref(this, start, end);
            let mut atom = this.atom(AKind::Word(r), w, a, d, id, up, va);
            if sizing && s.break_words {
                atom.minw = 1;
            }
            out.push(atom);
        };
        let space = |this: &Self, out: &mut Vec<Atom>| {
            let mut atom = this.atom(AKind::Space, space_w, a, d, id, up, va);
            atom.minw = 0;
            out.push(atom);
        };
        if s.white_space == WhiteSpace::Pre {
            let mut line_start = 0;
            for (i, c) in text.char_indices() {
                if c != '\n' {
                    continue;
                }
                if text[line_start..i].chars().any(|c| c != '\r') {
                    push_word(self, line_start, i, out);
                }
                out.push(self.atom(AKind::Break, 0, a, d, id, up, va));
                line_start = i + 1;
            }
            if text[line_start..].chars().any(|c| c != '\r') {
                push_word(self, line_start, text.len(), out);
            }
            return;
        }
        let newline_breaks = matches!(s.white_space, WhiteSpace::PreWrap | WhiteSpace::PreLine);
        let is_space = |c: char| c.is_whitespace() && c != '\u{a0}';
        let mut word_start: Option<usize> = None;
        let mut pending_space = false;
        for (i, c) in text.char_indices() {
            if c == '\n' && newline_breaks {
                if let Some(start) = word_start.take() {
                    push_word(self, start, i, out);
                }
                pending_space = false;
                out.push(self.atom(AKind::Break, 0, a, d, id, up, va));
            } else if is_space(c) {
                if let Some(start) = word_start.take() {
                    push_word(self, start, i, out);
                }
                if preserve {
                    space(self, out);
                } else {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    space(self, out);
                    pending_space = false;
                }
                if word_start.is_none() {
                    word_start = Some(i);
                }
            }
        }
        if let Some(start) = word_start {
            push_word(self, start, text.len(), out);
        }
        if pending_space {
            space(self, out);
        }
    }

    // ---- laying out lines ---------------------------------------------------------------------

    pub fn layout_inline(&mut self, container: BoxId, kids: &[BoxId], x: i32, y: &mut i32, w: i32, flow: &mut Flow) {
        let col = Col { avail: w, sizing: false };
        let atoms = self.collect_all(kids, &col, container);
        let content = atoms.iter().any(|a| a.is_content() || matches!(a.kind, AKind::Break));
        if !content && !atoms.iter().any(|a| matches!(a.kind, AKind::Float | AKind::Abs)) {
            return;
        }
        if content {
            *y += flow.pending.total();
            flow.pending = Margin::default();
        }
        self.place_lines(atoms, container, x, y, w, flow);
    }

    #[allow(clippy::too_many_arguments)]
    fn place_lines(&mut self, atoms: Vec<Atom>, container: BoxId, x: i32, y: &mut i32, w: i32, flow: &mut Flow) {
        let cs = self.st(container);
        let wraps = cs.white_space.wraps();
        let (sa, sd) = self.strut(container);
        let strut_h = sa + sd;
        let indent = len(cs.text_indent, w);
        let mut first_line = true;
        let mut line: Vec<usize> = Vec::new();
        let mut used = 0;
        let mut last_break: Option<usize> = None;
        let mut deferred: Vec<BoxId> = Vec::new();
        let mut open_boxes: Vec<BoxId> = Vec::new();
        let (mut band_l, mut band_r) = self.band(*y, strut_h, x, w);
        let mut i = 0;
        let mut guard = 0;
        while i < atoms.len() {
            guard += 1;
            if guard > atoms.len() * 8 + 64 {
                break;
            }
            let atom = &atoms[i];
            let line_has_content = line.iter().any(|&k| atoms[k].is_content());
            match &atom.kind {
                AKind::Break => {
                    self.flush_line(&atoms, &mut line, container, band_l + if first_line { indent } else { 0 }, band_r, y, true, &mut open_boxes, wraps);
                    first_line = false;
                    used = 0;
                    last_break = None;
                    for f in deferred.drain(..) {
                        self.float_box(f, x, *y, w);
                    }
                    let (l, r) = self.band(*y, strut_h, x, w);
                    band_l = l;
                    band_r = r;
                    i += 1;
                    continue;
                }
                AKind::Float => {
                    if line_has_content {
                        deferred.push(atom.bid);
                    } else {
                        let at = *y + flow.pending.total().max(0) * 0;
                        self.float_box(atom.bid, x, at, w);
                        let (l, r) = self.band(*y, strut_h, x, w);
                        band_l = l;
                        band_r = r;
                    }
                    i += 1;
                    continue;
                }
                AKind::Abs => {
                    self.queue_abs(atom.bid, band_l + used, *y);
                    i += 1;
                    continue;
                }
                AKind::Space => {
                    let last_is_space = line.iter().rev().find(|&&k| !matches!(atoms[k].kind, AKind::Open | AKind::Close)).is_none_or(|&k| matches!(atoms[k].kind, AKind::Space));
                    if !last_is_space && line_has_content {
                        let prev = line.last().map(|&k| atoms[k].kind.clone());
                        if prev.is_some() && wraps {
                            last_break = Some(line.len());
                        }
                        line.push(i);
                        used += atom.w;
                    }
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let avail = (band_r - band_l - if first_line { indent } else { 0 }).max(0);
            if let Some(&prev) = line.iter().rev().find(|&&k| !matches!(atoms[k].kind, AKind::Open | AKind::Close)) {
                if wraps && breakable(&atoms[prev].kind, &atom.kind) && !matches!(atom.kind, AKind::Open | AKind::Close) {
                    last_break = Some(line.len());
                }
            }
            let counted = !matches!(atom.kind, AKind::Open | AKind::Close);
            if wraps && counted && line_has_content && used + atom.w > avail {
                match last_break.filter(|&k| k > 0 && k < line.len()) {
                    Some(k) => {
                        let mut rest = line.split_off(k);
                        while rest.first().is_some_and(|&r| matches!(atoms[r].kind, AKind::Space)) {
                            rest.remove(0);
                        }
                        self.flush_line(&atoms, &mut line, container, band_l + if first_line { indent } else { 0 }, band_r, y, false, &mut open_boxes, wraps);
                        first_line = false;
                        for f in deferred.drain(..) {
                            self.float_box(f, x, *y, w);
                        }
                        let (l, r) = self.band(*y, strut_h, x, w);
                        band_l = l;
                        band_r = r;
                        used = rest.iter().map(|&r| atoms[r].w).sum();
                        line = rest;
                        last_break = None;
                        continue;
                    }
                    None => {
                        self.flush_line(&atoms, &mut line, container, band_l + if first_line { indent } else { 0 }, band_r, y, false, &mut open_boxes, wraps);
                        first_line = false;
                        for f in deferred.drain(..) {
                            self.float_box(f, x, *y, w);
                        }
                        let (l, r) = self.band(*y, strut_h, x, w);
                        band_l = l;
                        band_r = r;
                        used = 0;
                        last_break = None;
                        continue;
                    }
                }
            }
            if line.is_empty() && counted && atom.w > avail && !self.bfc_floats_empty() {
                // Does not fit beside the floats: drop below the next float edge and try again.
                if let Some(next) = self.next_float_bottom(*y) {
                    if next > *y {
                        *y = next;
                        let (l, r) = self.band(*y, strut_h, x, w);
                        band_l = l;
                        band_r = r;
                        continue;
                    }
                }
            }
            line.push(i);
            used += atom.w;
            i += 1;
        }
        self.flush_line(&atoms, &mut line, container, band_l + if first_line { indent } else { 0 }, band_r, y, true, &mut open_boxes, wraps);
        for f in deferred.drain(..) {
            self.float_box(f, x, *y, w);
        }
    }

    pub fn band(&self, y: i32, h: i32, x0: i32, w: i32) -> (i32, i32) {
        self.bfc_band(y, y + h.max(1), x0, x0 + w)
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_line(&mut self, atoms: &[Atom], line: &mut Vec<usize>, container: BoxId, left: i32, right: i32, y: &mut i32, forced: bool, open_boxes: &mut Vec<BoxId>, wraps: bool) {
        let cs = self.st(container);
        let (sa, sd) = self.strut(container);
        // Trailing spaces hang off the end of the line.
        while let Some(&last) = line.last() {
            if matches!(atoms[last].kind, AKind::Space) {
                line.pop();
            } else {
                break;
            }
        }
        let has_content = line.iter().any(|&k| atoms[k].is_content() || matches!(atoms[k].kind, AKind::Open | AKind::Close));
        if !has_content {
            if forced {
                *y += sa + sd;
            }
            line.clear();
            return;
        }
        let real_content = line.iter().any(|&k| atoms[k].is_content());
        if !real_content && !forced {
            // Only inline-box edges: carry the open/close state without a line.
            for &k in line.iter() {
                match atoms[k].kind {
                    AKind::Open => open_boxes.push(atoms[k].bid),
                    AKind::Close => {
                        if let Some(at) = open_boxes.iter().rposition(|&b| b == atoms[k].bid) {
                            open_boxes.remove(at);
                        }
                    }
                    _ => {}
                }
            }
            line.clear();
            return;
        }
        // Vertical metrics.
        let (mut asc, mut desc) = (sa, sd);
        let mut tops: Vec<i32> = Vec::new();
        let mut bottoms: Vec<i32> = Vec::new();
        let mut ups: Vec<i32> = Vec::with_capacity(line.len());
        for &k in line.iter() {
            let a = &atoms[k];
            let mut up = a.up;
            match a.valign {
                VAlign::Top | VAlign::TextTop => {
                    tops.push(a.asc + a.desc);
                    ups.push(0);
                    continue;
                }
                VAlign::Bottom | VAlign::TextBottom => {
                    bottoms.push(a.asc + a.desc);
                    ups.push(0);
                    continue;
                }
                VAlign::Middle => {
                    let xh = font_px(self.st(container)) / 4;
                    up = xh - (a.asc - a.desc) / 2 * 0 + (a.asc - a.desc) / 2 * 0;
                    up = xh + (a.desc - a.asc) / 2 + a.up;
                }
                _ => {}
            }
            ups.push(up);
            if matches!(a.kind, AKind::Open | AKind::Close) && !real_content {
                continue;
            }
            asc = asc.max(a.asc + up);
            desc = desc.max(a.desc - up);
        }
        for h in tops {
            if h > asc + desc {
                desc += h - (asc + desc);
            }
        }
        for h in bottoms {
            if h > asc + desc {
                asc += h - (asc + desc);
            }
        }
        let line_h = asc + desc;
        let top = *y;
        let baseline = top + asc;
        // Horizontal placement.
        let width = right - left;
        let total: i32 = line.iter().map(|&k| atoms[k].w).sum();
        let spaces = line.iter().filter(|&&k| matches!(atoms[k].kind, AKind::Space)).count() as i32;
        let (mut shift, mut extra_per_space, mut extra_rem) = (0, 0, 0);
        match cs.align {
            Align::Left => {}
            Align::Center => shift = ((width - total) / 2).max(0),
            Align::Right => shift = (width - total).max(0),
            Align::Justify => {
                if !forced && spaces > 0 && width > total && wraps {
                    extra_per_space = (width - total) / spaces;
                    extra_rem = (width - total) % spaces;
                }
            }
        }
        let overflow = total > width && cs.ellipsis && !wraps && cs.is_clipped();
        let ellipsis_room = if overflow { width } else { i32::MAX };
        if self.first_baseline.is_none() {
            self.first_baseline = Some(baseline);
        }
        self.last_baseline = Some(baseline);
        if self.dry > 0 {
            for &k in line.iter() {
                match atoms[k].kind {
                    AKind::Open => open_boxes.push(atoms[k].bid),
                    AKind::Close => {
                        if let Some(at) = open_boxes.iter().rposition(|&b| b == atoms[k].bid) {
                            open_boxes.remove(at);
                        }
                    }
                    _ => {}
                }
            }
            line.clear();
            *y += line_h;
            return;
        }
        // Pass 1: positions and inline-box fragments.
        struct Frag {
            bid: BoxId,
            x0: i32,
            x1: i32,
            first: bool,
            last: bool,
        }
        let mut xs: Vec<i32> = Vec::with_capacity(line.len());
        let mut frags: Vec<Frag> = Vec::new();
        let mut open: Vec<(BoxId, i32, bool)> = open_boxes.iter().map(|&b| (b, left + shift, false)).collect();
        let mut cursor = left + shift;
        let mut seen_space = 0;
        for (n, &k) in line.iter().enumerate() {
            let a = &atoms[k];
            xs.push(cursor);
            match a.kind {
                AKind::Open => {
                    let m = self.margins(self.st(a.bid), 0);
                    open.push((a.bid, cursor + m[3].max(0), true));
                }
                AKind::Close => {
                    if let Some(at) = open.iter().rposition(|(b, _, _)| *b == a.bid) {
                        let (bid, x0, first) = open.remove(at);
                        let m = self.margins(self.st(a.bid), 0);
                        frags.push(Frag { bid, x0, x1: cursor + a.w - m[1].max(0), first, last: true });
                    }
                }
                _ => {}
            }
            let mut w = a.w;
            if matches!(a.kind, AKind::Space) {
                w += extra_per_space + if seen_space < extra_rem { 1 } else { 0 };
                seen_space += 1;
            }
            cursor += w;
            let _ = n;
        }
        let end_x = cursor;
        for (bid, x0, first) in open.drain(..) {
            frags.push(Frag { bid, x0, x1: end_x, first, last: false });
            open_boxes_push(open_boxes, bid);
        }
        // Boxes that closed on this line leave the carried set.
        open_boxes.retain(|b| !frags.iter().any(|f| f.bid == *b && f.last));
        // Pass 2: inline-box backgrounds, borders and hit rectangles.
        for f in &frags {
            let s = self.st(f.bid);
            let (fa, fd) = ascent_descent(self, s);
            let p = self.padding(s, 0);
            let bd = Self::border(s);
            let up = atoms.iter().find(|a| a.bid == f.bid).map_or(0, |a| a.up);
            let ry = baseline - fa - p[0] - bd[0] - up;
            let rh = fa + fd + p[0] + p[2] + bd[0] + bd[2];
            let (rx0, rx1) = (f.x0, f.x1);
            let mut r = Rect { x: rx0, y: ry, w: (rx1 - rx0).max(0), h: rh };
            if !f.first {
                r.x -= 0;
            }
            self.emit_inline_fragment(f.bid, r, f.first, f.last);
            if let Some(node) = self.tree.boxes[f.bid].node {
                if !self.tree.boxes[f.bid].anonymous {
                    self.buf.rects.push(NodeRect { node, x: rx0, y: top, w: (rx1 - rx0).max(0), h: line_h });
                }
            }
        }
        // Pass 3: the atoms themselves.
        let mut link_run: Option<(NodeId, i32, i32)> = None;
        let mut flush_link = |this: &mut Self, run: &mut Option<(NodeId, i32, i32)>| {
            if let Some((node, x0, x1)) = run.take() {
                if let Some(href) = this.dom.attr(node, "href") {
                    this.buf.links.push(LinkRect { x: x0, y: top, w: (x1 - x0).max(0), h: line_h, href: href.to_string(), node });
                }
            }
        };
        let mut cut_at: Option<usize> = None;
        let mut spent = 0;
        for (n, &k) in line.iter().enumerate() {
            let a = &atoms[k];
            let x0 = xs[n];
            let mut w = a.w;
            if matches!(a.kind, AKind::Space) {
                w += extra_per_space + if (0..n).filter(|&m| matches!(atoms[line[m]].kind, AKind::Space)).count() < extra_rem as usize { 1 } else { 0 };
            }
            if cut_at.is_some() {
                break;
            }
            if overflow && spent + w > ellipsis_room && a.is_content() {
                cut_at = Some(n);
            }
            spent += w;
            match a.link {
                Some(node) if a.is_content() || matches!(a.kind, AKind::Space) => match &mut link_run {
                    Some((cur, _, x1)) if *cur == node => *x1 = x0 + w,
                    _ => {
                        flush_link(self, &mut link_run);
                        link_run = Some((node, x0, x0 + w));
                    }
                },
                _ => {
                    if a.is_content() {
                        flush_link(self, &mut link_run);
                    }
                }
            }
            let s = self.st(a.bid);
            if !s.visible && !matches!(a.kind, AKind::Block { .. }) {
                continue;
            }
            let up = match a.valign {
                VAlign::Top | VAlign::TextTop => asc - a.asc,
                VAlign::Bottom | VAlign::TextBottom => -(desc - a.desc),
                _ => ups[n],
            };
            let base = match a.valign {
                VAlign::Top | VAlign::TextTop => top + a.asc,
                VAlign::Bottom | VAlign::TextBottom => top + line_h - a.desc,
                _ => baseline - up,
            };
            match &a.kind {
                AKind::Word(text) => {
                    let (fa, _) = ascent_descent(self, s);
                    let mut word_w = a.w;
                    let mut text_ref = *text;
                    if let Some(cut) = cut_at {
                        if cut == n {
                            let room = (ellipsis_room - (spent - w)).max(0);
                            let (shorter, tw) = self.truncate_word(a, text_ref, room);
                            text_ref = shorter;
                            word_w = tw;
                        }
                    }
                    self.emit(Item::Text {
                        x: x0,
                        y: base - fa,
                        w: word_w,
                        text: text_ref,
                        size: font_px(s),
                        color: s.color,
                        bold: s.bold,
                        italic: s.italic,
                        mono: s.mono,
                        underline: s.underline,
                        strike: s.strike,
                        transform: s.transform,
                        preformatted: s.white_space.keeps_spaces(),
                        spacing: px(s.letter_spacing),
                    });
                }
                AKind::Space => {
                    if s.underline || s.strike {
                        let (fa, fd) = ascent_descent(self, s);
                        let size = font_px(s);
                        if s.underline {
                            self.rect(x0, base + (fd / 3).max(1), w, (size / 12).max(1), s.decoration_color);
                        }
                        if s.strike {
                            self.rect(x0, base - fa / 3, w, (size / 14).max(1), s.decoration_color);
                        }
                    }
                }
                AKind::Image | AKind::Control | AKind::Placeholder => {
                    let (rx, ry) = (x0 + a.ml, base - (a.asc - a.mt));
                    self.draw_replaced(a.bid, rx, ry, a.ew, a.eh);
                }
                AKind::Block { bw, bh, ml, mt } => {
                    let above = a.asc - mt;
                    let (bx, by) = (x0 + ml, base - above);
                    self.layout_box_at(a.bid, bx, by, *bw, Some(*bh), None);
                }
                _ => {}
            }
        }
        flush_link(self, &mut link_run);
        line.clear();
        *y += line_h;
    }

    /// Shortens a word until it and an ellipsis fit in `room` pixels.
    fn truncate_word(&mut self, atom: &Atom, text: TextRef, room: i32) -> (TextRef, i32) {
        let s = self.st(atom.bid);
        let source: String = text.resolve(self.dom, &self.generated).to_string();
        let ellipsis = "\u{2026}";
        let ew = self.measure_plain(ellipsis, s);
        let mut out = String::new();
        let mut width = 0;
        for c in source.chars() {
            let cw = self.measure_text(c.encode_utf8(&mut [0; 4]), s, false);
            if width + cw + ew > room {
                break;
            }
            out.push(c);
            width += cw;
        }
        out.push_str(ellipsis);
        (self.generated_text(out), width + ew)
    }

    fn emit_inline_fragment(&mut self, bid: BoxId, r: Rect, first: bool, last: bool) {
        let s = self.st(bid);
        if !s.visible || r.w <= 0 {
            return;
        }
        let radius = self.radii(s, r.w, r.h);
        let radius = [if first { radius[0] } else { 0 }, if last { radius[1] } else { 0 }, if last { radius[2] } else { 0 }, if first { radius[3] } else { 0 }];
        for sh in s.shadows.iter().rev().filter(|sh| !sh.inset) {
            self.emit(Item::Shadow { x: r.x + px(sh.x), y: r.y + px(sh.y), w: r.w, h: r.h, radius: radius[0], blur: px(sh.blur), color: sh.color, inset: false });
        }
        if s.background >> 24 != 0 {
            if radius.iter().any(|&v| v > 0) {
                self.emit(Item::Round { x: r.x, y: r.y, w: r.w, h: r.h, radius, color: s.background });
            } else {
                self.rect(r.x, r.y, r.w, r.h, s.background);
            }
        }
        self.emit_bg_layers(s, r.x, r.y, r.w, r.h, radius, true);
        let mut b = Self::border(s);
        if !first {
            b[3] = 0;
        }
        if !last {
            b[1] = 0;
        }
        if b.iter().any(|&v| v > 0) {
            if radius.iter().any(|&v| v > 0) {
                self.emit(Item::Ring { x: r.x, y: r.y, w: r.w, h: r.h, radius, width: b, color: s.border_color });
            } else {
                for side in 0..4 {
                    let (rx, ry, rw, rh) = match side {
                        0 => (r.x, r.y, r.w, b[0]),
                        2 => (r.x, r.y + r.h - b[2], r.w, b[2]),
                        1 => (r.x + r.w - b[1], r.y + b[0], b[1], r.h - b[0] - b[2]),
                        _ => (r.x, r.y + b[0], b[3], r.h - b[0] - b[2]),
                    };
                    if s.border_style[side] != crate::style::BorderStyle::None {
                        self.rect(rx, ry, rw, rh, s.border_color[side]);
                    }
                }
            }
        }
    }

    // ---- intrinsic sizes ----------------------------------------------------------------------

    /// The min-content and max-content widths of a box's content (padding and border excluded).
    pub fn intrinsic_content(&mut self, id: BoxId) -> (i32, i32) {
        if let Some(hit) = self.intrinsic[id] {
            return hit;
        }
        if self.depth > 300 {
            return (0, 0);
        }
        self.depth += 1;
        let tree = self.tree;
        let kind = tree.boxes[id].kind;
        let kids = &tree.boxes[id].children;
        let result = match kind {
            BoxKind::Image | BoxKind::Control | BoxKind::Placeholder => {
                let (w, _, _) = self.replaced_metrics(id, 0);
                (w, w)
            }
            BoxKind::Table | BoxKind::InlineTable => self.table_intrinsic(id),
            BoxKind::Flex | BoxKind::InlineFlex => self.flex_intrinsic(id),
            BoxKind::Grid | BoxKind::InlineGrid => self.grid_intrinsic(id),
            _ => {
                if kids.iter().any(|&k| tree.is_inline_in_flow(k)) {
                    self.ifc_intrinsic(id, kids)
                } else {
                    let (mut min, mut max) = (0, 0);
                    for &k in kids {
                        if tree.is_out_of_flow(k) {
                            continue;
                        }
                        let (kmin, kmax) = self.outer_intrinsic(k);
                        min = min.max(kmin);
                        max = max.max(kmax);
                    }
                    (min, max)
                }
            }
        };
        self.depth -= 1;
        self.intrinsic[id] = Some(result);
        result
    }

    /// Intrinsic sizes including the box's own margins, padding and border.
    pub fn outer_intrinsic(&mut self, id: BoxId) -> (i32, i32) {
        let s = self.st(id);
        if self.kind(id) == BoxKind::Text {
            return (0, 0);
        }
        let (ex, _) = self.extras(s, 0);
        let m = self.margins(s, 0);
        let margins = m[1].max(0) * if s.margin[1].is_auto() { 0 } else { 1 } + m[3].max(0) * if s.margin[3].is_auto() { 0 } else { 1 };
        let (cmin, cmax) = self.intrinsic_content(id);
        let adjust = |v: i32| if s.border_box { (v - ex).max(0) } else { v.max(0) };
        let (mut min, mut max) = (cmin, cmax);
        if let Length::Px(_) = s.width {
            let w = adjust(len(s.width, 0));
            (min, max) = (w, w);
        } else if s.width.has_percent() {
            min = 0;
        }
        if let Length::Px(_) = s.max_width {
            let m = adjust(len(s.max_width, 0));
            min = min.min(m);
            max = max.min(m);
        }
        if let Length::Px(_) = s.min_width {
            let m = adjust(len(s.min_width, 0));
            min = min.max(m);
            max = max.max(m);
        }
        (min + ex + margins, max + ex + margins)
    }

    fn ifc_intrinsic(&mut self, container: BoxId, kids: &[BoxId]) -> (i32, i32) {
        let col = Col { avail: 0, sizing: true };
        let atoms = self.collect_all(kids, &col, container);
        let cs = self.st(container);
        let wraps = cs.white_space.wraps();
        let (mut min, mut max, mut line) = (0, 0, 0);
        let mut run_trailing_space = 0;
        for a in &atoms {
            match a.kind {
                AKind::Break => {
                    max = max.max(line - run_trailing_space);
                    line = 0;
                    run_trailing_space = 0;
                }
                AKind::Abs => {}
                AKind::Float => {
                    min = min.max(a.minw);
                    line += a.w;
                    run_trailing_space = 0;
                }
                AKind::Space => {
                    line += a.w;
                    run_trailing_space = a.w;
                }
                _ => {
                    min = min.max(a.minw);
                    line += a.w;
                    if !matches!(a.kind, AKind::Open | AKind::Close) || a.w != 0 {
                        run_trailing_space = 0;
                    }
                }
            }
        }
        max = max.max(line - run_trailing_space);
        if !wraps {
            min = max;
        }
        (min, max)
    }
}

fn open_boxes_push(open_boxes: &mut Vec<BoxId>, bid: BoxId) {
    if !open_boxes.contains(&bid) {
        open_boxes.push(bid);
    }
}

/// How far an inline box's `vertical-align` lifts its contents, and the alignment kind that needs
/// the aligned box's own extents.
fn vertical_shift(s: &Style) -> (i32, VAlign) {
    let size = font_px(s);
    match s.vertical_align {
        VAlign::Sub => (-(size / 5).max(1), VAlign::Baseline),
        VAlign::Super => ((size / 3).max(1), VAlign::Baseline),
        VAlign::Offset(p) => (px(p), VAlign::Baseline),
        other => (0, other),
    }
}

#[allow(dead_code)]
pub(super) fn is_inline_display(d: Display) -> bool {
    d.is_inline_level()
}
