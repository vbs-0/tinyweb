//! Block formatting: normal flow with margin collapsing, floats, `clear`, positioning (relative,
//! absolute, fixed, `z-index` layers), overflow clipping, and the shared box machinery
//! (decorations, independent layout, dry-run measurement) that flex, grid and tables reuse.

use super::boxes::{BoxId, BoxKind, BoxTree};
use super::*;
use crate::style::{BgImage, BgSize, BorderStyle, Clear, Display, Float, Overflow, Position, Style};
use crate::values::Length;
use alloc::string::ToString;
use core::mem;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Margin {
    pub pos: i32,
    pub neg: i32,
}

impl Margin {
    pub fn of(v: i32) -> Margin {
        if v >= 0 { Margin { pos: v, neg: 0 } } else { Margin { pos: 0, neg: v } }
    }
    pub fn collapse(self, o: Margin) -> Margin {
        Margin { pos: self.pos.max(o.pos), neg: self.neg.min(o.neg) }
    }
    pub fn total(self) -> i32 {
        self.pos + self.neg
    }
}

#[derive(Default)]
pub(super) struct Flow {
    pub pending: Margin,
}

#[derive(Clone, Copy)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

struct FloatBox {
    left: bool,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
}

#[derive(Default)]
pub(super) struct Bfc {
    floats: Vec<FloatBox>,
    last_top: i32,
}

impl Bfc {
    /// The free horizontal range `[left, right)` for a line or box occupying `[y0, y1)`.
    fn band(&self, y0: i32, y1: i32, cb_x0: i32, cb_x1: i32) -> (i32, i32) {
        let (mut l, mut r) = (cb_x0, cb_x1);
        for f in &self.floats {
            if f.y0 < y1.max(y0 + 1) && f.y1 > y0 {
                if f.left {
                    l = l.max(f.x1);
                } else {
                    r = r.min(f.x0);
                }
            }
        }
        (l, r)
    }

    fn clear_y(&self, left: bool, right: bool) -> Option<i32> {
        self.floats.iter().filter(|f| (f.left && left) || (!f.left && right)).map(|f| f.y1).max()
    }

    fn next_bottom(&self, y: i32) -> Option<i32> {
        self.floats.iter().filter(|f| f.y1 > y).map(|f| f.y1).min()
    }

    fn lowest(&self) -> Option<i32> {
        self.floats.iter().map(|f| f.y1).max()
    }
}

pub(super) struct Pending {
    pub id: BoxId,
    pub sx: i32,
    pub sy: i32,
    pub cb: usize,
    pub order: u32,
}

#[derive(Default)]
pub(super) struct Stack {
    neg: Vec<(i32, Layer)>,
    pos: Vec<(i32, Layer)>,
}

pub(super) struct Cx<'a, 'b> {
    pub input: &'a Input<'b>,
    pub dom: &'a Dom,
    pub tree: &'a BoxTree,
    pub fonts: &'a FontBook,
    pub res: &'a mut dyn Resources,
    pub vw: i32,
    pub vh: i32,
    pub buf: Layer,
    pub fixed: Layer,
    pub generated: Vec<String>,
    pub images: Vec<String>,
    pub trace: Vec<String>,
    pub caret: Option<(i32, i32, i32)>,
    pub dry: u32,
    pub alpha: u8,
    pub bfcs: Vec<Bfc>,
    pub cb_count: usize,
    pub pending: Vec<Pending>,
    pub pending_fixed: Vec<Pending>,
    pub stacks: Vec<Stack>,
    pub intrinsic: Vec<Option<(i32, i32)>>,
    pub measured: Map<(BoxId, i32), (i32, Option<i32>)>,
    pub last_baseline: Option<i32>,
    pub first_baseline: Option<i32>,
    pub depth: u32,
    pub order: u32,
    pub canvas_owner: Option<NodeId>,
    pub content_dy: i32,
    /// Bottom of the lowest in-flow content seen this layout. The root/body may have an explicit
    /// height (Wikipedia sets `html, body { height: 100% }`), but the page still scrolls over
    /// everything its normal flow produced.
    pub extent_bottom: i32,
}

const MAX_DEPTH: u32 = 400;

/// Diagnostic switch: when the embedder sets this, every laid-out block records how its content
/// height was computed. Off in normal operation.
pub static TRACE_HEIGHTS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub(super) fn fits(w: i32, min: i32, max: i32) -> i32 {
    w.max(min).min(max.max(min))
}

impl<'a, 'b> Cx<'a, 'b> {
    pub fn new(input: &'a Input<'b>, tree: &'a BoxTree, res: &'a mut dyn Resources) -> Cx<'a, 'b> {
        Cx {
            input,
            dom: input.dom,
            tree,
            fonts: input.fonts,
            res,
            vw: input.width,
            vh: input.viewport_height.max(1),
            buf: Layer::default(),
            fixed: Layer::default(),
            generated: Vec::new(),
            images: Vec::new(),
            trace: Vec::new(),
            caret: None,
            dry: 0,
            alpha: 255,
            bfcs: Vec::new(),
            cb_count: 0,
            pending: Vec::new(),
            pending_fixed: Vec::new(),
            stacks: Vec::new(),
            intrinsic: alloc::vec![None; tree.boxes.len()],
            measured: Map::new(),
            last_baseline: None,
            first_baseline: None,
            depth: 0,
            order: 0,
            canvas_owner: None,
            content_dy: 0,
            extent_bottom: 0,
        }
    }

    pub fn st(&self, id: BoxId) -> &'a Style {
        let tree: &'a BoxTree = self.tree;
        &tree.boxes[id].style
    }

    pub fn kind(&self, id: BoxId) -> BoxKind {
        self.tree.boxes[id].kind
    }

    pub fn bfc_band(&self, y0: i32, y1: i32, x0: i32, x1: i32) -> (i32, i32) {
        self.bfcs.last().map_or((x0, x1), |b| b.band(y0, y1, x0, x1))
    }

    pub fn bfc_floats_empty(&self) -> bool {
        self.bfcs.last().is_none_or(|b| b.floats.is_empty())
    }

    pub fn next_float_bottom(&self, y: i32) -> Option<i32> {
        self.bfcs.last().and_then(|b| b.next_bottom(y))
    }

    pub fn bfc_clear(&self, left: bool, right: bool) -> Option<i32> {
        self.bfcs.last().and_then(|b| b.clear_y(left, right))
    }

    /// The content height a flex or grid container is stretched to by `height` or `min-height`.
    fn definite_content_height(&self, id: BoxId, avail: i32, cb_h: Option<i32>) -> Option<i32> {
        let s = self.st(id);
        let flexible = matches!(self.kind(id), BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid);
        if !flexible || (s.height.is_auto() && s.min_height.is_auto()) {
            return None;
        }
        let (_, ev) = self.extras(s, avail);
        Some(self.used_height(s, 0, avail, cb_h, ev))
    }

    // ---- emission -----------------------------------------------------------------------------

    pub fn emit(&mut self, mut item: Item) {
        if self.dry > 0 {
            return;
        }
        if self.alpha != 255 {
            match &mut item {
                Item::Rect { color, .. } | Item::Round { color, .. } | Item::Shadow { color, .. } => *color = fade(*color, self.alpha),
                Item::Text { color, .. } => *color = fade(*color, self.alpha),
                Item::Ring { color, .. } => {
                    for c in color.iter_mut() {
                        *c = fade(*c, self.alpha);
                    }
                }
                Item::Image { alpha, .. } | Item::Gradient { alpha, .. } | Item::BgImage { alpha, .. } => *alpha = (u32::from(*alpha) * u32::from(self.alpha) / 255) as u8,
                _ => {}
            }
        }
        self.buf.items.push(item);
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if color >> 24 != 0 && w > 0 && h > 0 {
            self.emit(Item::Rect { x, y, w, h, color });
        }
    }

    pub fn note_image(&mut self, src: &str) {
        if !src.is_empty() && !self.images.iter().any(|s| s == src) {
            self.images.push(src.to_string());
        }
    }

    // ---- driver -------------------------------------------------------------------------------

    pub fn run(&mut self) -> Layout {
        let dom = self.dom;
        let styles = self.input.styles;
        let html = dom.find("html").unwrap_or(0);
        let body = dom.find("body");
        let (background_owner, background) = if styles.style(html).background >> 24 != 0 || !styles.style(html).bg_layers.is_empty() {
            (html, styles.style(html))
        } else {
            let b = body.unwrap_or(html);
            (b, styles.style(b))
        };
        let canvas_color = background.background;
        self.canvas_owner = Some(background_owner);
        self.extent_bottom = 0;
        self.bfcs.push(Bfc::default());
        self.stacks.push(Stack::default());
        let root = self.tree.root;
        let mut y = 0;
        let mut flow = Flow::default();
        let width = self.input.width;
        self.block_child(root, 0, &mut y, width, &mut flow, false, Some(self.vh));
        y += flow.pending.total();
        let flow_bottom = self.bfcs[0].lowest().unwrap_or(0);
        let mut height = y.max(flow_bottom).max(self.extent_bottom);
        self.resolve_pending(0, Rect { x: 0, y: 0, w: self.vw, h: self.vh });
        let fixed_boxes: Vec<Pending> = mem::take(&mut self.pending_fixed);
        let mut fixed_boxes = fixed_boxes;
        fixed_boxes.sort_by_key(|p| (self.st(p.id).z_index.unwrap_or(0), p.order));
        let saved = mem::take(&mut self.buf);
        let saved_stacks = mem::take(&mut self.stacks);
        self.stacks.push(Stack::default());
        for p in fixed_boxes {
            self.abs_box(p, Rect { x: 0, y: 0, w: self.vw, h: self.vh });
        }
        let mut fixed_layer = mem::replace(&mut self.buf, saved);
        let fixed_stack = self.stacks.pop().unwrap();
        self.stacks = saved_stacks;
        let mut fixed_all = Layer::default();
        for (_, l) in sorted(fixed_stack.neg) {
            append(&mut fixed_all, l);
        }
        append(&mut fixed_all, mem::take(&mut fixed_layer));
        for (_, l) in sorted(fixed_stack.pos) {
            append(&mut fixed_all, l);
        }
        let root_stack = self.stacks.pop().unwrap();
        let mut main = Layer::default();
        for (_, l) in sorted(root_stack.neg) {
            append(&mut main, l);
        }
        append(&mut main, mem::take(&mut self.buf));
        for (_, l) in sorted(root_stack.pos) {
            append(&mut main, l);
        }
        // The canvas background goes first and covers the whole page.
        let mut canvas_items = Vec::new();
        let mut saved_items = mem::take(&mut self.buf.items);
        self.dry = 0;
        let canvas_h = height.max(self.vh);
        self.emit_bg_layers(background, 0, 0, self.vw.max(width), canvas_h, [0; 4], false);
        mem::swap(&mut canvas_items, &mut self.buf.items);
        mem::swap(&mut saved_items, &mut self.buf.items);
        if !canvas_items.is_empty() {
            canvas_items.append(&mut main.items);
            main.items = canvas_items;
        }
        height = height.max(0);
        finish(
            self.input,
            Finished {
                layer: main,
                fixed: fixed_all,
                height,
                background: canvas_color,
                generated_text: mem::take(&mut self.generated),
                images: mem::take(&mut self.images),
                caret: self.caret,
            },
        )
    }

    /// Lays out the absolutely positioned boxes whose containing block was the `cb`th open
    /// positioned box, now that its rectangle is known.
    pub fn resolve_pending(&mut self, cb: usize, rect: Rect) {
        let mut mine: Vec<Pending> = Vec::new();
        let mut keep: Vec<Pending> = Vec::new();
        for p in mem::take(&mut self.pending) {
            if p.cb == cb { mine.push(p) } else { keep.push(p) }
        }
        self.pending = keep;
        mine.sort_by_key(|p| p.order);
        for p in mine {
            self.abs_box(p, rect);
        }
    }

    // ---- layers -------------------------------------------------------------------------------

    /// Runs `body` with a fresh layer and registers the result in the current stacking context at
    /// `z`; nested `z-index` layers inside it stay inside it.
    pub fn in_layer(&mut self, z: i32, body: impl FnOnce(&mut Self)) {
        if self.dry > 0 {
            body(self);
            return;
        }
        let saved = mem::take(&mut self.buf);
        self.stacks.push(Stack::default());
        body(self);
        let ctx = self.stacks.pop().unwrap();
        let own = mem::replace(&mut self.buf, saved);
        let mut merged = Layer::default();
        for (_, l) in sorted(ctx.neg) {
            append(&mut merged, l);
        }
        append(&mut merged, own);
        for (_, l) in sorted(ctx.pos) {
            append(&mut merged, l);
        }
        let parent = self.stacks.last_mut().expect("a stacking context is always open");
        if z < 0 { parent.neg.push((z, merged)) } else { parent.pos.push((z, merged)) }
    }

    // ---- geometry helpers ---------------------------------------------------------------------

    pub fn padding(&self, s: &Style, base: i32) -> [i32; 4] {
        [len(s.padding[0], base), len(s.padding[1], base), len(s.padding[2], base), len(s.padding[3], base)]
    }

    pub fn border(s: &Style) -> [i32; 4] {
        [px(s.border[0]), px(s.border[1]), px(s.border[2]), px(s.border[3])]
    }

    pub fn margins(&self, s: &Style, base: i32) -> [i32; 4] {
        [len(s.margin[0], base), len(s.margin[1], base), len(s.margin[2], base), len(s.margin[3], base)]
    }

    /// Padding plus border on both sides of an axis: `[horizontal, vertical]`.
    pub fn extras(&self, s: &Style, base: i32) -> (i32, i32) {
        let p = self.padding(s, base);
        let b = Self::border(s);
        (p[1] + p[3] + b[1] + b[3], p[0] + p[2] + b[0] + b[2])
    }

    pub fn radii(&self, s: &Style, w: i32, h: i32) -> [i32; 4] {
        let limit = w.min(h).max(0) / 2;
        let mut r = [0; 4];
        for i in 0..4 {
            r[i] = match s.radius[i] {
                Length::Percent(p) => px(w.min(h) as f32 * p / 100.0),
                other => len(other, w),
            }
            .clamp(0, limit);
        }
        r
    }

    /// Does the box start a new block formatting context?
    pub fn establishes_bfc(&self, id: BoxId) -> bool {
        let s = self.st(id);
        let kind = self.kind(id);
        s.float != Float::None
            || s.is_out_of_flow()
            || s.is_clipped()
            || matches!(kind, BoxKind::InlineBlock | BoxKind::Cell | BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid | BoxKind::Table | BoxKind::InlineTable | BoxKind::Caption)
            || self.tree.boxes[id].node.is_some_and(|n| self.dom.tag(n) == Some("html"))
    }

    fn is_empty_block(&self, id: BoxId) -> bool {
        let b = &self.tree.boxes[id];
        b.children.iter().all(|&c| {
            let cb = &self.tree.boxes[c];
            cb.kind == BoxKind::Text && cb.style.white_space.wraps() && cb.node.and_then(|n| self.dom.text(n)).is_some_and(|t| t.trim().is_empty())
        })
    }

    /// The top margin of a box merged with the top margin of its first in-flow block child, when
    /// nothing separates them.
    fn collapsed_top(&self, id: BoxId, avail: i32) -> Margin {
        let s = self.st(id);
        let own = Margin::of(len(s.margin[0], avail));
        if px(s.border[0]) != 0 || len(s.padding[0], avail) != 0 || self.establishes_bfc(id) || s.clear != Clear::None {
            return own;
        }
        for &kid in &self.tree.boxes[id].children {
            if self.tree.is_out_of_flow(kid) || self.tree.is_float(kid) {
                continue;
            }
            let k = &self.tree.boxes[kid];
            match k.kind {
                BoxKind::Text if k.node.and_then(|n| self.dom.text(n)).is_some_and(|t| t.trim().is_empty()) => continue,
                BoxKind::Block | BoxKind::Flex | BoxKind::Grid | BoxKind::Table => {
                    if self.is_empty_block(kid) && matches!(k.kind, BoxKind::Block) && self.st(kid).height.is_auto() {
                        return own;
                    }
                    return own.collapse(self.collapsed_top(kid, avail));
                }
                _ => return own,
            }
        }
        own
    }

    /// The offset a `position: relative` box is drawn at.
    fn relative_offset(&self, s: &Style, w: i32, h: i32) -> (i32, i32) {
        if s.position != Position::Relative {
            return (0, 0);
        }
        let [top, right, bottom, left] = s.inset;
        let dx = if !left.is_auto() { len(left, w) } else if !right.is_auto() { -len(right, w) } else { 0 };
        let dy = if !top.is_auto() { len(top, h) } else if !bottom.is_auto() { -len(bottom, h) } else { 0 };
        (dx, dy)
    }

    // ---- width resolution ---------------------------------------------------------------------

    /// The used content width of a block-level box and its horizontal margins. `fill` is whether an
    /// auto width fills the container (normal flow) or shrinks to fit (floats, inline-blocks).
    pub fn block_width(&mut self, id: BoxId, avail: i32, fill: bool) -> (i32, i32, i32) {
        let s = self.st(id);
        let (ex, _) = self.extras(s, avail);
        let m = self.margins(s, avail);
        let (mut ml, mut mr) = (if s.margin[3].is_auto() { 0 } else { m[3] }, if s.margin[1].is_auto() { 0 } else { m[1] });
        let adjust = |v: i32| if s.border_box { (v - ex).max(0) } else { v.max(0) };
        let mut cw = match s.width {
            Length::Auto => {
                if fill {
                    (avail - ml - mr - ex).max(0)
                } else {
                    let (min, max) = self.intrinsic_content(id);
                    fits((avail - ml - mr - ex).max(0), min, max)
                }
            }
            Length::MinContent => self.intrinsic_content(id).0,
            Length::MaxContent => self.intrinsic_content(id).1,
            Length::FitContent => {
                let (min, max) = self.intrinsic_content(id);
                fits((avail - ml - mr - ex).max(0), min, max)
            }
            other => adjust(len(other, avail)),
        };
        if let Some(max) = s.max_width.resolve(avail).filter(|_| !s.max_width.is_auto()) {
            cw = cw.min(adjust(max));
        } else if s.max_width.is_content_keyword() {
            let (min, maxc) = self.intrinsic_content(id);
            cw = cw.min(if s.max_width == Length::MinContent { min } else { maxc });
        }
        if let Some(min) = s.min_width.resolve(avail).filter(|_| !s.min_width.is_auto()) {
            cw = cw.max(adjust(min));
        }
        cw = cw.max(0);
        let free = avail - (cw + ex + ml + mr);
        let (auto_l, auto_r) = (s.margin[3].is_auto(), s.margin[1].is_auto());
        if free > 0 {
            if auto_l && auto_r {
                ml = free / 2;
                mr = free - ml;
            } else if auto_l {
                ml = free;
            } else if auto_r {
                mr = free;
            }
        }
        (cw, ml, mr)
    }

    /// The used content height for a box whose content measured `content_h`.
    pub fn used_height(&self, s: &Style, content_h: i32, avail_w: i32, cb_h: Option<i32>, extra_v: i32) -> i32 {
        let adjust = |v: i32| if s.border_box { (v - extra_v).max(0) } else { v.max(0) };
        let mut h = match s.height {
            Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent => content_h,
            other => match (other.has_percent(), cb_h) {
                (true, None) => content_h,
                (true, Some(base)) => adjust(len(other, base)),
                _ => adjust(len(other, avail_w)),
            },
        };
        if !s.max_height.is_auto() {
            let max = if s.max_height.has_percent() { cb_h.map(|b| len(s.max_height, b)) } else { Some(len(s.max_height, avail_w)) };
            if let Some(max) = max {
                h = h.min(adjust(max));
            }
        }
        if !s.min_height.is_auto() {
            let min = if s.min_height.has_percent() { cb_h.map(|b| len(s.min_height, b)) } else { Some(len(s.min_height, avail_w)) };
            if let Some(min) = min {
                h = h.max(adjust(min));
            }
        }
        if let Some(ratio) = s.aspect_ratio {
            if s.height.is_auto() && ratio > 0.0 {
                h = h.max(px(avail_w as f32 / ratio));
            }
        }
        h
    }

    // ---- block children -----------------------------------------------------------------------

    /// Lays out a normal-flow block-level child of a block container.
    #[allow(clippy::too_many_arguments)]
    pub fn block_child(&mut self, id: BoxId, x: i32, y: &mut i32, avail: i32, flow: &mut Flow, via_parent: bool, cb_h: Option<i32>) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.block_child_inner(id, x, y, avail, flow, via_parent, cb_h);
        self.depth -= 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn block_child_inner(&mut self, id: BoxId, x: i32, y: &mut i32, avail: i32, flow: &mut Flow, via_parent: bool, cb_h: Option<i32>) {
        let s = self.st(id);
        let kind = self.kind(id);
        let [mt, _, mb, _] = self.margins(s, avail);
        let [pt, _, pb, _] = self.padding(s, avail);
        let [bt, _, bb, _] = Self::border(s);
        let bfc_root = self.establishes_bfc(id);
        let (ex, ev) = self.extras(s, avail);
        // A table is wider than its container only through its own sizing; blocks fill.
        let (mut cw, mut ml, _mr) = if matches!(kind, BoxKind::Table) { (0, 0, 0) } else { self.block_width(id, avail, true) };

        if kind != BoxKind::Table && s.height.is_auto() && self.is_empty_block(id) && pt + pb + bt + bb == 0 && s.min_height.is_auto() && !bfc_root && s.clear == Clear::None && self.tree.boxes[id].children.iter().all(|&c| !self.tree.is_float(c) && !self.tree.is_out_of_flow(c)) {
            flow.pending = flow.pending.collapse(Margin::of(mt)).collapse(Margin::of(mb));
            if self.dry == 0 {
                if let (Some(node), false) = (self.tree.boxes[id].node, self.tree.boxes[id].anonymous) {
                    self.buf.rects.push(NodeRect { node, x: x + ml, y: *y + flow.pending.total(), w: cw + ex, h: 0 });
                }
            }
            return;
        }

        let own = if via_parent { Margin::default() } else { self.collapsed_top(id, avail) };
        flow.pending = flow.pending.collapse(own);
        let mut top = *y + flow.pending.total();
        flow.pending = Margin::default();
        if s.clear != Clear::None {
            let bfc = self.bfcs.last().unwrap();
            if let Some(clear) = bfc.clear_y(matches!(s.clear, Clear::Left | Clear::Both), matches!(s.clear, Clear::Right | Clear::Both)) {
                top = top.max(clear);
            }
        }
        *y = top;

        let mut bx = x + ml;
        // A BFC root with auto width fits in the space beside floats.
        let mut avail_w = avail;
        if bfc_root && s.float == Float::None && !s.is_out_of_flow() && s.width.is_auto() && !self.bfcs.last().unwrap().floats.is_empty() {
            let (l, r) = self.bfcs.last().unwrap().band(top, top + 1, x, x + avail);
            if l > x || r < x + avail {
                avail_w = (r - l).max(0);
                let (w2, ml2, _) = self.block_width(id, avail_w, true);
                cw = w2;
                ml = ml2;
                bx = l + ml;
            }
        }

        if kind == BoxKind::Table || kind == BoxKind::InlineTable {
            self.table_in_flow(id, bx, y, avail_w, flow);
            return;
        }

        let border_w = cw + ex;
        let (rdx, rdy) = self.relative_offset(s, avail, cb_h.unwrap_or(0));
        let (dx, dy) = (rdx, rdy);
        let child_cbh = if s.height.is_auto() { None } else { Some(self.used_height(s, 0, avail, cb_h, ev)) };
        let first_collapses = bt + pt == 0 && !bfc_root;
        let faded = self.begin_alpha(s);
        let frame = self.begin_box(id);
        let positioned = s.position != Position::Static || s.translate != (Length::Px(0.0), Length::Px(0.0)) && false;
        let my_cb = if positioned {
            self.cb_count += 1;
            self.cb_count
        } else {
            self.cb_count
        };
        let rect_slot = self.rect_slot(id);
        let link_slot = self.link_slot(id);

        let content_x = bx + dx + self.padding(s, avail)[3] + Self::border(s)[3];
        let content_top = top + dy + bt + pt;
        let mut content_h;
        let mut inner_pending = Margin::default();
        let saved_first = self.first_baseline.take();
        if bfc_root {
            self.bfcs.push(Bfc::default());
            let forced = self.definite_content_height(id, avail, cb_h);
            content_h = self.layout_contents(id, content_x, content_top, cw, forced, child_cbh, &mut inner_pending);
            let bfc = self.bfcs.pop().unwrap();
            if let Some(low) = bfc.lowest() {
                content_h = content_h.max(low - content_top);
            }
            content_h += inner_pending.total().max(0) * 0;
            let _ = inner_pending;
            inner_pending = Margin::default();
        } else {
            let mut cy = content_top;
            let mut inner = Flow::default();
            self.layout_flow_children(id, content_x, &mut cy, cw, &mut inner, first_collapses, child_cbh);
            if bb + pb > 0 || !s.height.is_auto() {
                cy += inner.pending.total();
                inner.pending = Margin::default();
            }
            inner_pending = inner.pending;
            content_h = cy - content_top;
        }
        if self.dry == 0 && !s.is_clipped() {
            self.extent_bottom = self.extent_bottom.max(content_top + content_h);
        }
        let my_first = self.first_baseline;
        self.first_baseline = saved_first.or(my_first);
        let h = self.used_height(s, content_h, avail, cb_h, ev);
        if TRACE_HEIGHTS.load(core::sync::atomic::Ordering::Relaxed) && self.dry == 0 {
            if let Some(n) = self.tree.boxes[id].node {
                self.trace.push(alloc::format!("node={} <{}> #{} .{} ctop={} ch={} cbh={:?}", n, self.dom.tag(n).unwrap_or("?"), self.dom.attr(n, "id").unwrap_or(""), self.dom.attr(n, "class").unwrap_or(""), content_top, content_h, cb_h));
            }
        }
        let box_h = bt + pt + h + pb + bb;
        let rect = Rect { x: bx + dx, y: top + dy, w: border_w, h: box_h };
        if positioned {
            self.resolve_pending(my_cb, Rect { x: rect.x + Self::border(s)[3], y: rect.y + Self::border(s)[0], w: border_w - Self::border(s)[3] - Self::border(s)[1], h: box_h - Self::border(s)[0] - Self::border(s)[2] });
            self.cb_count -= 1;
        }
        self.patch_slots(rect_slot, link_slot, rect);
        self.end_box(id, frame, rect);
        self.end_alpha(faded);
        if matches!(s.display, Display::ListItem) && !s.list_inside {
            let keep = self.first_baseline;
            self.first_baseline = my_first;
            self.outside_marker(id, rect.x + Self::border(s)[3] + self.padding(s, avail)[3], rect.y);
            self.first_baseline = keep;
        }
        *y = top + box_h;
        flow.pending = if bb + pb > 0 || bfc_root || !s.height.is_auto() { Margin::of(mb) } else { inner_pending.collapse(Margin::of(mb)) };
    }

    /// Lays out the children of a block container in normal flow (block or inline content).
    #[allow(clippy::too_many_arguments)]
    pub fn layout_flow_children(&mut self, id: BoxId, x: i32, y: &mut i32, w: i32, flow: &mut Flow, first_collapses: bool, cb_h: Option<i32>) {
        let tree = self.tree;
        let kids = &tree.boxes[id].children;
        if kids.iter().any(|&k| tree.is_inline_in_flow(k)) {
            if TRACE_HEIGHTS.load(core::sync::atomic::Ordering::Relaxed) && self.dry == 0 {
                if let Some(n) = tree.boxes[id].node {
                    let kinds: Vec<String> = kids.iter().map(|&k| alloc::format!("{:?}{}", tree.boxes[k].kind, if tree.is_inline_in_flow(k) { "/inl" } else { "" })).collect();
                    self.trace.push(alloc::format!("INLINEPATH container node={} <{}> kids=[{}]", n, self.dom.tag(n).unwrap_or("?"), kinds.join(" ")));
                }
            }
            self.layout_inline(id, kids, x, y, w, flow);
            return;
        }
        let mut first = true;
        for &kid in kids {
            if tree.is_out_of_flow(kid) {
                self.queue_abs(kid, x, *y + flow.pending.total());
                continue;
            }
            if tree.is_float(kid) {
                self.layout_float(kid, x, y, w, flow);
                continue;
            }
            self.block_child(kid, x, y, w, flow, first_collapses && first, cb_h);
            first = false;
        }
    }

    /// Lays out a box's contents for formatting contexts that manage their own flow; returns the
    /// content height.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_contents(&mut self, id: BoxId, x: i32, y: i32, w: i32, forced_h: Option<i32>, cb_h: Option<i32>, pending_out: &mut Margin) -> i32 {
        let _ = pending_out;
        match self.kind(id) {
            BoxKind::Flex | BoxKind::InlineFlex => self.layout_flex(id, x, y, w, forced_h),
            BoxKind::Grid | BoxKind::InlineGrid => self.layout_grid(id, x, y, w, forced_h),
            BoxKind::Image | BoxKind::Control | BoxKind::Placeholder => 0,
            _ => {
                let mut cy = y;
                let mut flow = Flow::default();
                self.layout_flow_children(id, x, &mut cy, w, &mut flow, false, cb_h);
                cy += flow.pending.total();
                cy - y
            }
        }
    }

    // ---- box frames: decorations, clipping, offsets ----------------------------------------------

    fn begin_alpha(&mut self, s: &Style) -> u8 {
        let saved = self.alpha;
        if s.opacity != 255 {
            self.alpha = (u32::from(self.alpha) * u32::from(s.opacity) / 255) as u8;
        }
        saved
    }

    fn end_alpha(&mut self, saved: u8) {
        self.alpha = saved;
    }

    fn needs_frame(&self, s: &Style) -> bool {
        s.background >> 24 != 0
            || !s.bg_layers.is_empty()
            || s.border.iter().any(|&b| b > 0.0)
            || !s.shadows.is_empty()
            || s.is_clipped()
            || s.outline.is_some()
            || s.translate != (Length::Px(0.0), Length::Px(0.0))
    }

    /// Starts collecting a box's contents so its decorations can be drawn beneath them once its
    /// size is known.
    fn begin_box(&mut self, id: BoxId) -> Option<Layer> {
        if self.dry > 0 || !self.needs_frame(self.st(id)) {
            return None;
        }
        Some(mem::take(&mut self.buf))
    }

    fn end_box(&mut self, id: BoxId, frame: Option<Layer>, r: Rect) {
        let Some(outer) = frame else { return };
        let s = self.st(id);
        let children = mem::replace(&mut self.buf, outer);
        let start = self.buf.items.len();
        let (links_at, rects_at) = (self.buf.links.len(), self.buf.rects.len());
        self.emit_decor(id, r);
        let clipped = s.is_clipped();
        let radius = self.radii(s, r.w, r.h);
        if clipped {
            let b = Self::border(s);
            self.buf.items.push(Item::ClipPush { x: r.x + b[3], y: r.y + b[0], w: (r.w - b[1] - b[3]).max(0), h: (r.h - b[0] - b[2]).max(0), radius });
        }
        append(&mut self.buf, children);
        if clipped {
            self.buf.items.push(Item::ClipPop);
        }
        let (tx, ty) = (s.translate.0, s.translate.1);
        if tx != Length::Px(0.0) || ty != Length::Px(0.0) {
            let (dx, dy) = (len(tx, r.w), len(ty, r.h));
            for item in &mut self.buf.items[start..] {
                item.translate(dx, dy);
            }
            for l in &mut self.buf.links[links_at..] {
                l.x += dx;
                l.y += dy;
            }
            for n in &mut self.buf.rects[rects_at..] {
                n.x += dx;
                n.y += dy;
            }
        }
    }

    fn rect_slot(&mut self, id: BoxId) -> Option<usize> {
        if self.dry > 0 {
            return None;
        }
        let node = self.tree.boxes[id].node?;
        if self.tree.boxes[id].anonymous {
            return None;
        }
        self.buf.rects.push(NodeRect { node, x: 0, y: 0, w: 0, h: 0 });
        Some(self.buf.rects.len() - 1)
    }

    fn link_slot(&mut self, id: BoxId) -> Option<usize> {
        if self.dry > 0 {
            return None;
        }
        let b = &self.tree.boxes[id];
        let node = b.node?;
        if self.dom.tag(node) != Some("a") || b.kind == BoxKind::Inline {
            return None;
        }
        let href = self.dom.attr(node, "href")?.to_string();
        self.buf.links.push(LinkRect { x: 0, y: 0, w: 0, h: 0, href, node });
        Some(self.buf.links.len() - 1)
    }

    fn patch_slots(&mut self, rect: Option<usize>, link: Option<usize>, r: Rect) {
        if let Some(i) = rect {
            if let Some(slot) = self.buf.rects.get_mut(i) {
                slot.x = r.x;
                slot.y = r.y;
                slot.w = r.w;
                slot.h = r.h;
            }
        }
        if let Some(i) = link {
            if let Some(slot) = self.buf.links.get_mut(i) {
                slot.x = r.x;
                slot.y = r.y;
                slot.w = r.w;
                slot.h = r.h;
            }
        }
    }

    // ---- decorations --------------------------------------------------------------------------

    pub fn emit_decor(&mut self, id: BoxId, r: Rect) {
        let s = self.st(id);
        if !s.visible {
            return;
        }
        let radius = self.radii(s, r.w, r.h);
        for sh in s.shadows.iter().rev().filter(|sh| !sh.inset) {
            let (spread, blur) = (px(sh.spread), px(sh.blur));
            let grow = spread;
            self.emit(Item::Shadow { x: r.x + px(sh.x) - grow, y: r.y + px(sh.y) - grow, w: r.w + 2 * grow, h: r.h + 2 * grow, radius: radius[0].max(radius[1]).max(grow.min(0) * 0) + grow.max(0), blur, color: sh.color, inset: false });
        }
        let owner = self.tree.boxes[id].node.is_some() && self.tree.boxes[id].node == self.canvas_owner;
        if !owner && s.background >> 24 != 0 {
            if radius.iter().any(|&v| v > 0) {
                self.emit(Item::Round { x: r.x, y: r.y, w: r.w, h: r.h, radius, color: s.background });
            } else {
                self.rect(r.x, r.y, r.w, r.h, s.background);
            }
        }
        if !owner {
            self.emit_bg_layers(s, r.x, r.y, r.w, r.h, radius, true);
        }
        for sh in s.shadows.iter().filter(|sh| sh.inset) {
            self.emit(Item::Shadow { x: r.x, y: r.y, w: r.w, h: r.h, radius: radius[0], blur: px(sh.blur).max(1), color: sh.color, inset: true });
        }
        self.emit_borders(s, r, radius);
        if let Some(o) = s.outline {
            let w = px(o.width).max(1);
            let off = px(o.offset);
            self.emit(Item::Ring { x: r.x - off - w, y: r.y - off - w, w: r.w + 2 * (off + w), h: r.h + 2 * (off + w), radius: [radius[0] + w; 4], width: [w; 4], color: [o.color; 4] });
        }
    }

    pub fn emit_bg_layers(&mut self, s: &Style, x: i32, y: i32, w: i32, h: i32, radius: [i32; 4], clip_radius: bool) {
        if s.background >> 24 != 0 && !clip_radius {
            self.rect(x, y, w, h, s.background);
        }
        let radius = if clip_radius { radius } else { [0; 4] };
        for layer in s.bg_layers.iter().rev() {
            match &layer.image {
                BgImage::Gradient(g) => {
                    self.emit(Item::Gradient { x, y, w, h, radius, gradient: Rc::new(g.clone()), alpha: 255 });
                }
                BgImage::Url(src) => {
                    self.note_image(src);
                    let Some((iw, ih)) = self.res.image_size(src) else { continue };
                    if iw <= 0 || ih <= 0 {
                        continue;
                    }
                    let (tw, th) = match layer.size {
                        BgSize::Auto => (iw, ih),
                        BgSize::Cover => {
                            let scale = (w as f32 / iw as f32).max(h as f32 / ih as f32);
                            (px(iw as f32 * scale).max(1), px(ih as f32 * scale).max(1))
                        }
                        BgSize::Contain => {
                            let scale = (w as f32 / iw as f32).min(h as f32 / ih as f32);
                            (px(iw as f32 * scale).max(1), px(ih as f32 * scale).max(1))
                        }
                        BgSize::Explicit(cw, ch) => {
                            let tw = if cw.is_auto() { None } else { Some(len(cw, w)) };
                            let th = if ch.is_auto() { None } else { Some(len(ch, h)) };
                            match (tw, th) {
                                (Some(a), Some(b)) => (a.max(1), b.max(1)),
                                (Some(a), None) => (a.max(1), (ih * a / iw.max(1)).max(1)),
                                (None, Some(b)) => ((iw * b / ih.max(1)).max(1), b.max(1)),
                                _ => (iw, ih),
                            }
                        }
                    };
                    let place = |pos: Length, space: i32, tile: i32| -> i32 {
                        match pos {
                            Length::Percent(p) => px((space - tile) as f32 * p / 100.0),
                            other => len(other, space),
                        }
                    };
                    let (ox, oy) = (x + place(layer.pos_x, w, tw), y + place(layer.pos_y, h, th));
                    self.emit(Item::BgImage { x, y, w, h, src: src.clone(), ox, oy, tw, th, repeat_x: layer.repeat_x, repeat_y: layer.repeat_y, alpha: 255, radius });
                }
            }
        }
    }

    fn emit_borders(&mut self, s: &Style, r: Rect, radius: [i32; 4]) {
        let b = Self::border(s);
        if b.iter().all(|&v| v <= 0) {
            return;
        }
        let colors = s.border_color;
        if radius.iter().any(|&v| v > 0) {
            self.emit(Item::Ring { x: r.x, y: r.y, w: r.w, h: r.h, radius, width: b, color: colors });
            return;
        }
        for side in 0..4 {
            let width = b[side];
            let color = colors[side];
            if width <= 0 || color >> 24 == 0 || s.border_style[side] == BorderStyle::None {
                continue;
            }
            let (rx, ry, rw, rh) = match side {
                0 => (r.x, r.y, r.w, width),
                2 => (r.x, r.y + r.h - width, r.w, width),
                1 => (r.x + r.w - width, r.y + b[0], width, r.h - b[0] - b[2]),
                _ => (r.x, r.y + b[0], width, r.h - b[0] - b[2]),
            };
            match s.border_style[side] {
                BorderStyle::Dashed | BorderStyle::Dotted => {
                    let (dash, gap) = if s.border_style[side] == BorderStyle::Dashed { (width * 3, width * 3) } else { (width, width) };
                    let horizontal = side % 2 == 0;
                    let total = if horizontal { rw } else { rh };
                    let mut at = 0;
                    let mut count = 0;
                    while at < total && count < 400 {
                        let seg = dash.min(total - at);
                        if horizontal { self.rect(rx + at, ry, seg, rh, color) } else { self.rect(rx, ry + at, rw, seg, color) }
                        at += dash + gap;
                        count += 1;
                    }
                }
                BorderStyle::Double if width >= 3 => {
                    let line = width / 3;
                    let (ax, ay, aw, ah, bx, by, bw, bh) = match side {
                        0 | 2 => (rx, ry, rw, line, rx, ry + rh - line, rw, line),
                        _ => (rx, ry, line, rh, rx + rw - line, ry, line, rh),
                    };
                    self.rect(ax, ay, aw, ah, color);
                    self.rect(bx, by, bw, bh, color);
                }
                _ => self.rect(rx, ry, rw, rh, color),
            }
        }
    }

    /// The bullet or number of an outside list marker, placed beside the first line.
    fn outside_marker(&mut self, id: BoxId, content_x: i32, top: i32) {
        if self.dry > 0 {
            return;
        }
        let s = self.st(id);
        if !s.visible || s.list_style == crate::style::ListStyle::None {
            return;
        }
        let size = super::inline::font_px(s);
        let baseline = self.first_baseline.unwrap_or(top + size);
        let color = s.color;
        let index = self.tree.boxes[id].node.map_or(1, |n| super::boxes::list_index(self.input, n));
        if let Some(text) = super::boxes::marker_text(s.list_style, index) {
            let w = self.measure_plain(&text, s);
            let (asc, _) = super::inline::ascent_descent(self, s);
            let at = self.generated_text(text);
            self.emit(Item::Text {
                x: content_x - w - (size / 3).max(2),
                y: baseline - asc,
                w,
                text: at,
                size,
                color,
                bold: s.bold,
                italic: false,
                mono: s.mono,
                underline: false,
                strike: false,
                transform: crate::style::Transform::None,
                preformatted: false,
                spacing: 0,
            });
            return;
        }
        let dot = (size / 3).max(4);
        let (dx, dy) = (content_x - dot - (size / 3).max(3), baseline - (size * 3 / 10).max(3) - dot / 2);
        if s.list_style == crate::style::ListStyle::Circle {
            self.emit(Item::Ring { x: dx, y: dy, w: dot, h: dot, radius: [dot / 2; 4], width: [1; 4], color: [color; 4] });
        } else if s.list_style == crate::style::ListStyle::Square {
            self.rect(dx, dy, dot, dot, color);
        } else {
            self.emit(Item::Round { x: dx, y: dy, w: dot, h: dot, radius: [dot / 2; 4], color });
        }
    }

    // ---- floats -------------------------------------------------------------------------------

    /// Places a float: it is sized, positioned beside earlier floats and laid out where it lands.
    pub fn layout_float(&mut self, id: BoxId, x: i32, y: &mut i32, w: i32, flow: &mut Flow) {
        let at = *y + flow.pending.total();
        let (fx, fy, _) = self.float_box(id, x, at, w);
        let _ = (fx, fy);
    }

    /// Returns the float's border box position and size, having placed and drawn it.
    pub fn float_box(&mut self, id: BoxId, cb_x: i32, y: i32, cb_w: i32) -> (i32, i32, (i32, i32)) {
        let s = self.st(id);
        let m = self.margins(s, cb_w);
        let (ex, ev) = self.extras(s, cb_w);
        let (cw, ml, mr) = self.block_width(id, cb_w, false);
        let mut forced = None;
        let kind = self.kind(id);
        let mut cw = cw;
        let (content_h, baseline) = if kind == BoxKind::Table || kind == BoxKind::InlineTable {
            cw = self.table_width(id, cb_w) - ex;
            (self.measure_table(id, cw + ex).0 - ev, None)
        } else if kind.is_replaced() {
            let (w, h, _) = self.replaced_metrics(id, cb_w);
            cw = w - ex;
            (h - ev, None)
        } else {
            self.measure(id, cw)
        };
        let _ = baseline;
        let h = self.used_height(s, content_h, cb_w, None, ev);
        if !s.height.is_auto() {
            forced = Some(h + ev);
        }
        let box_h = forced.unwrap_or(h + ev);
        let outer_w = cw + ex + ml.max(0) + mr.max(0);
        let outer_h = box_h + m[0] + m[2];
        let left = s.float == Float::Left;
        let clear_to = s.clear;
        let mut top = y.max(self.bfcs.last().unwrap().last_top);
        if clear_to != Clear::None {
            if let Some(c) = self.bfcs.last().unwrap().clear_y(matches!(clear_to, Clear::Left | Clear::Both), matches!(clear_to, Clear::Right | Clear::Both)) {
                top = top.max(c);
            }
        }
        let (l, r);
        {
            let bfc = self.bfcs.last().unwrap();
            let mut probe = top;
            loop {
                let (bl, br) = bfc.band(probe, probe + outer_h.max(1), cb_x, cb_x + cb_w);
                if br - bl >= outer_w || bfc.next_bottom(probe).is_none() {
                    top = probe;
                    l = bl;
                    r = br;
                    break;
                }
                probe = bfc.next_bottom(probe).unwrap();
            }
        }
        let outer_x = if left { l } else { (r - outer_w).max(cb_x.min(l)) };
        {
            let bfc = self.bfcs.last_mut().unwrap();
            bfc.floats.push(FloatBox { left, x0: outer_x, x1: outer_x + outer_w, y0: top, y1: top + outer_h });
            bfc.last_top = top;
        }
        let bx = outer_x + ml;
        let by = top + m[0];
        if kind == BoxKind::Table || kind == BoxKind::InlineTable {
            self.table_at(id, bx, by, cw + ex);
        } else {
            self.layout_box_at(id, bx, by, cw + ex, forced, None);
        }
        (bx, by, (cw + ex, box_h))
    }

    // ---- independent boxes --------------------------------------------------------------------

    /// Lays out the box as its own formatting context with its border box at `(x, y)` and
    /// `border_w` wide. Returns `(border-box height, baseline offset from the top)`.
    pub fn layout_box_at(&mut self, id: BoxId, x: i32, y: i32, border_w: i32, forced_h: Option<i32>, cb_h: Option<i32>) -> (i32, Option<i32>) {
        if self.depth > MAX_DEPTH {
            return (0, None);
        }
        self.depth += 1;
        let r = self.layout_box_at_inner(id, x, y, border_w, forced_h, cb_h);
        self.depth -= 1;
        r
    }

    fn layout_box_at_inner(&mut self, id: BoxId, x: i32, y: i32, border_w: i32, forced_h: Option<i32>, cb_h: Option<i32>) -> (i32, Option<i32>) {
        let s = self.st(id);
        if self.kind(id).is_replaced() {
            return self.replaced_at(id, x, y, border_w, forced_h);
        }
        let (ex, ev) = self.extras(s, border_w);
        let cw = (border_w - ex).max(0);
        let p = self.padding(s, border_w);
        let b = Self::border(s);
        let (rdx, rdy) = self.relative_offset(s, border_w, cb_h.unwrap_or(0));
        let (x, y) = (x + rdx, y + rdy);
        let faded = self.begin_alpha(s);
        let frame = self.begin_box(id);
        let positioned = s.position != Position::Static;
        let my_cb = if positioned {
            self.cb_count += 1;
            self.cb_count
        } else {
            self.cb_count
        };
        let rect_slot = self.rect_slot(id);
        let link_slot = self.link_slot(id);
        let content_x = x + p[3] + b[3];
        let content_top = y + p[0] + b[0] + mem::take(&mut self.content_dy);
        let child_cbh = forced_h.map(|h| (h - ev).max(0)).or_else(|| if s.height.is_auto() { None } else { Some(self.used_height(s, 0, border_w, cb_h, ev)) });
        self.bfcs.push(Bfc::default());
        let saved_first = self.first_baseline.take();
        let saved_last = self.last_baseline.take();
        let mut pending_out = Margin::default();
        let mut content_h = self.layout_contents(id, content_x, content_top, cw, forced_h.map(|h| (h - ev).max(0)), child_cbh, &mut pending_out);
        let bfc = self.bfcs.pop().unwrap();
        if let Some(low) = bfc.lowest() {
            content_h = content_h.max(low - content_top);
        }
        let first = self.first_baseline.take();
        let last = self.last_baseline.take();
        self.first_baseline = saved_first;
        self.last_baseline = saved_last;
        let used = match forced_h {
            Some(h) => (h - ev).max(0),
            None => self.used_height(s, content_h, border_w, cb_h, ev),
        };
        if TRACE_HEIGHTS.load(core::sync::atomic::Ordering::Relaxed) && self.dry == 0 {
            if let Some(n) = self.tree.boxes[id].node {
                self.trace.push(alloc::format!("INDEP node={} <{}> #{} .{} kind={:?} content_h={} forced={:?} used={}", n, self.dom.tag(n).unwrap_or("?"), self.dom.attr(n, "id").unwrap_or(""), self.dom.attr(n, "class").unwrap_or(""), self.kind(id), content_h, forced_h, used));
            }
        }
        let box_h = used + ev;
        let rect = Rect { x, y, w: border_w, h: box_h };
        if positioned {
            self.resolve_pending(my_cb, Rect { x: x + b[3], y: y + b[0], w: border_w - b[1] - b[3], h: box_h - b[0] - b[2] });
            self.cb_count -= 1;
        }
        self.patch_slots(rect_slot, link_slot, rect);
        self.end_box(id, frame, rect);
        self.end_alpha(faded);
        if matches!(s.display, Display::ListItem) && !s.list_inside {
            self.first_baseline = first.or(self.first_baseline);
            self.outside_marker(id, content_x, content_top);
            self.first_baseline = saved_first;
        }
        let baseline = last.map(|bl| bl - y);
        (box_h, baseline.or(first.map(|bl| bl - y)))
    }

    /// Height and baseline of a box laid out as its own formatting context at the given content
    /// width, without emitting anything.
    pub fn measure(&mut self, id: BoxId, content_w: i32) -> (i32, Option<i32>) {
        if let Some(&hit) = self.measured.get(&(id, content_w)) {
            return hit;
        }
        if self.depth > MAX_DEPTH {
            return (0, None);
        }
        self.depth += 1;
        self.dry += 1;
        self.bfcs.push(Bfc::default());
        let pending_len = self.pending.len();
        let fixed_len = self.pending_fixed.len();
        let (saved_first, saved_last) = (self.first_baseline.take(), self.last_baseline.take());
        let mut out = Margin::default();
        let kind = self.kind(id);
        let mut h = if kind == BoxKind::Table || kind == BoxKind::InlineTable {
            let (ex, ev) = self.extras(self.st(id), content_w);
            self.measure_table(id, content_w + ex).0 - ev
        } else if kind.is_replaced() {
            let (_, ev) = self.extras(self.st(id), content_w);
            self.replaced_metrics(id, content_w).1 - ev
        } else {
            let forced = self.definite_content_height(id, content_w, None);
            self.layout_contents(id, 0, 0, content_w, forced, None, &mut out)
        };
        if let Some(low) = self.bfcs.last().and_then(|b| b.lowest()) {
            h = h.max(low);
        }
        let base = self.last_baseline.or(self.first_baseline);
        self.first_baseline = saved_first;
        self.last_baseline = saved_last;
        self.bfcs.pop();
        self.pending.truncate(pending_len);
        self.pending_fixed.truncate(fixed_len);
        self.dry -= 1;
        self.depth -= 1;
        let result = (h, base);
        if TRACE_HEIGHTS.load(core::sync::atomic::Ordering::Relaxed) {
            if let Some(n) = self.tree.boxes[id].node {
                self.trace.push(alloc::format!("MEASURE node={} <{}> #{} w={} h={}", n, self.dom.tag(n).unwrap_or("?"), self.dom.attr(n, "id").unwrap_or(""), content_w, h));
            }
        }
        self.measured.insert((id, content_w), result);
        result
    }

    // ---- positioning --------------------------------------------------------------------------

    /// Queues an absolutely positioned or fixed box found in flow at `(sx, sy)`.
    pub fn queue_abs(&mut self, id: BoxId, sx: i32, sy: i32) {
        if self.dry > 0 {
            return;
        }
        self.order += 1;
        let p = Pending { id, sx, sy, cb: self.cb_count, order: self.order };
        if self.st(id).position == Position::Fixed {
            self.pending_fixed.push(p);
        } else {
            self.pending.push(p);
        }
    }

    /// Lays out a queued positioned box inside its containing block.
    pub fn abs_box(&mut self, p: Pending, cb: Rect) {
        let id = p.id;
        let s = self.st(id);
        let [top, right, bottom, left] = s.inset;
        let m = self.margins(s, cb.w);
        let (ex, ev) = self.extras(s, cb.w);
        let kind = self.kind(id);
        let (auto_ml, auto_mr) = (s.margin[3].is_auto(), s.margin[1].is_auto());
        let (mut ml, mut mr) = (if auto_ml { 0 } else { m[3] }, if auto_mr { 0 } else { m[1] });
        let (mt, mb) = (if s.margin[0].is_auto() { 0 } else { m[0] }, if s.margin[2].is_auto() { 0 } else { m[2] });
        let left_v = if left.is_auto() { None } else { Some(len(left, cb.w)) };
        let right_v = if right.is_auto() { None } else { Some(len(right, cb.w)) };
        let top_v = if top.is_auto() { None } else { Some(len(top, cb.h)) };
        let bottom_v = if bottom.is_auto() { None } else { Some(len(bottom, cb.h)) };
        let adjust = |v: i32| if s.border_box { (v - ex).max(0) } else { v.max(0) };
        let content_w = match s.width {
            Length::Auto | Length::FitContent | Length::MinContent | Length::MaxContent => match (left_v, right_v, s.width) {
                (Some(l), Some(r), Length::Auto) => (cb.w - l - r - ml - mr - ex).max(0),
                _ => {
                    let room = (cb.w - left_v.unwrap_or(0) - right_v.unwrap_or(0) - ml - mr - ex).max(0);
                    let (min, max) = self.intrinsic_content(id);
                    match s.width {
                        Length::MinContent => min,
                        Length::MaxContent => max,
                        _ => fits(room, min, max),
                    }
                }
            },
            other => adjust(len(other, cb.w)),
        };
        let mut content_w = content_w;
        if !s.max_width.is_auto() && !s.max_width.is_content_keyword() {
            content_w = content_w.min(adjust(len(s.max_width, cb.w)));
        }
        if !s.min_width.is_auto() && !s.min_width.is_content_keyword() {
            content_w = content_w.max(adjust(len(s.min_width, cb.w)));
        }
        let border_w = content_w + ex;
        if let (Some(l), Some(r)) = (left_v, right_v) {
            let free = cb.w - l - r - border_w - ml - mr;
            if auto_ml && auto_mr {
                ml = (free / 2).max(0);
                mr = free - ml;
            } else if auto_ml {
                ml = free.max(0);
            }
        }
        let x = match (left_v, right_v) {
            (Some(l), _) => cb.x + l + ml,
            (None, Some(r)) => cb.x + cb.w - r - mr - border_w,
            (None, None) => p.sx + ml,
        };
        let _ = mr;
        let forced_h = match (top_v, bottom_v, s.height.is_auto()) {
            (Some(t), Some(b), true) => Some((cb.h - t - b - mt - mb).max(0)),
            _ => None,
        };
        let (content_h, _) = if kind == BoxKind::Table || kind == BoxKind::InlineTable {
            let (h, _) = self.measure_table(id, border_w);
            (h - ev, None)
        } else if kind.is_replaced() {
            let (_, h, _) = self.replaced_metrics(id, cb.w);
            (h - ev, None)
        } else {
            self.measure(id, content_w)
        };
        let used = match forced_h {
            Some(h) => h,
            None => self.used_height(s, content_h, cb.w, Some(cb.h), ev) + ev,
        };
        let used = if s.height.is_auto() && forced_h.is_none() { used.max(ev) } else { used };
        let y = match (top_v, bottom_v) {
            (Some(t), _) => cb.y + t + mt,
            (None, Some(b)) => cb.y + cb.h - b - mb - used,
            (None, None) => p.sy + mt,
        };
        let fixed = s.position == Position::Fixed;
        let z = s.z_index.unwrap_or(0);
        let saved_fixed_target = fixed;
        let _ = saved_fixed_target;
        self.in_layer(z, |this| {
            if kind == BoxKind::Table || kind == BoxKind::InlineTable {
                this.table_at(id, x, y, border_w);
            } else {
                this.layout_box_at(id, x, y, border_w, Some(used).filter(|_| forced_h.is_some() || !s.height.is_auto() || true), Some(cb.h));
            }
        });
    }
}

pub(super) fn sorted(mut layers: Vec<(i32, Layer)>) -> Vec<(i32, Layer)> {
    layers.sort_by_key(|(z, _)| *z);
    layers
}

pub(super) fn append(into: &mut Layer, from: Layer) {
    into.items.extend(from.items);
    into.links.extend(from.links);
    into.rects.extend(from.rects);
}
