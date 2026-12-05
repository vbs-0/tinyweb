//! Layout: turns the DOM and computed styles into a flat display list in document coordinates plus
//! the clickable link rectangles and per-element boxes, so painting, scrolling and hit testing need
//! no tree.
//!
//! The pipeline is `boxes` (a transient box tree with anonymous boxes, generated content and
//! blockified flex items) then the formatting contexts: `block` (normal flow, floats, margin
//! collapsing, positioning), `inline` (line boxes with baselines), `flex`, `grid`, `table`.

mod block;
mod boxes;
mod controls;
mod flex;
mod grid;
mod inline;
mod table;

use crate::dom::{Dom, NodeId};
use crate::style::{ObjectFit, Style, StyleEngine};
use crate::text::FontBook;
use crate::tile::{hash_layout, TileId, TILE_SIZE};
use crate::values::Gradient;
use crate::Resources;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use boxes::BoxTree;

pub use controls::Interaction;

/// Where a text display item gets its characters. `Dom` is a byte range in a text node, resolved
/// when the item is painted; `Generated` indexes `Layout::generated_text` for labels the engine
/// synthesises (list markers, form controls). Display items never own a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRef {
    Dom { node: NodeId, start: u32, end: u32 },
    Generated(u32),
}

impl TextRef {
    pub fn resolve<'a>(&self, dom: &'a Dom, generated: &'a [String]) -> &'a str {
        match *self {
            TextRef::Dom { node, start, end } => dom.text(node).and_then(|text| text.get(start as usize..end as usize)).unwrap_or(""),
            TextRef::Generated(index) => generated.get(index as usize).map(String::as_str).unwrap_or(""),
        }
    }
}

pub enum Item {
    Rect { x: i32, y: i32, w: i32, h: i32, color: u32 },
    /// A filled rectangle with rounded corners (top-left, top-right, bottom-right, bottom-left).
    Round { x: i32, y: i32, w: i32, h: i32, radius: [i32; 4], color: u32 },
    /// A border drawn around a rounded rectangle.
    Ring { x: i32, y: i32, w: i32, h: i32, radius: [i32; 4], width: [i32; 4], color: [u32; 4] },
    Text {
        x: i32,
        y: i32,
        w: i32,
        text: TextRef,
        size: i32,
        color: u32,
        bold: bool,
        italic: bool,
        mono: bool,
        underline: bool,
        strike: bool,
        transform: crate::style::Transform,
        preformatted: bool,
        /// Extra pixels after every character (`letter-spacing`).
        spacing: i32,
    },
    Image { x: i32, y: i32, w: i32, h: i32, src: String, alt: String, fit: ObjectFit, alpha: u8, radius: i32 },
    Gradient { x: i32, y: i32, w: i32, h: i32, radius: [i32; 4], gradient: Rc<Gradient>, alpha: u8 },
    /// A background image tiled inside `(x, y, w, h)`: one tile is `(tw, th)` pixels starting at
    /// `(ox, oy)`.
    BgImage { x: i32, y: i32, w: i32, h: i32, src: String, ox: i32, oy: i32, tw: i32, th: i32, repeat_x: bool, repeat_y: bool, alpha: u8, radius: [i32; 4] },
    /// A blurred shadow of the rounded rectangle `(x, y, w, h)`.
    Shadow { x: i32, y: i32, w: i32, h: i32, radius: i32, blur: i32, color: u32, inset: bool },
    ClipPush { x: i32, y: i32, w: i32, h: i32, radius: [i32; 4] },
    ClipPop,
}

impl Item {
    /// The rectangle the item can change pixels in, as `(x0, y0, x1, y1)`.
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        match self {
            Item::Rect { x, y, w, h, .. }
            | Item::Round { x, y, w, h, .. }
            | Item::Ring { x, y, w, h, .. }
            | Item::Image { x, y, w, h, .. }
            | Item::Gradient { x, y, w, h, .. }
            | Item::BgImage { x, y, w, h, .. }
            | Item::ClipPush { x, y, w, h, .. } => (*x, *y, *x + *w, *y + *h),
            Item::Text { x, y, w, size, spacing, .. } => {
                let pad = (*size / 4).max(2) + *spacing.max(&0);
                (*x - 1, *y - pad, *x + *w + pad, *y + *size + pad)
            }
            Item::Shadow { x, y, w, h, blur, .. } => (*x - *blur, *y - *blur, *x + *w + *blur, *y + *h + *blur),
            Item::ClipPop => (0, 0, 0, 0),
        }
    }

    /// Moves the item by `(dx, dy)`.
    pub fn translate(&mut self, dx: i32, dy: i32) {
        match self {
            Item::Rect { x, y, .. }
            | Item::Round { x, y, .. }
            | Item::Ring { x, y, .. }
            | Item::Text { x, y, .. }
            | Item::Image { x, y, .. }
            | Item::Gradient { x, y, .. }
            | Item::Shadow { x, y, .. }
            | Item::ClipPush { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Item::BgImage { x, y, ox, oy, .. } => {
                *x += dx;
                *y += dy;
                *ox += dx;
                *oy += dy;
            }
            Item::ClipPop => {}
        }
    }
}

#[derive(Clone)]
pub struct LinkRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub href: String,
    /// The `<a>` element.
    pub node: NodeId,
}

/// The border box of an element, for hit testing.
#[derive(Clone, Copy, Debug)]
pub struct NodeRect {
    pub node: NodeId,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Everything one layer of the page paints: items in paint order and the rectangles over them.
#[derive(Default)]
pub struct Layer {
    pub items: Vec<Item>,
    pub links: Vec<LinkRect>,
    pub rects: Vec<NodeRect>,
}

pub struct Layout {
    pub items: Vec<Item>,
    pub links: Vec<LinkRect>,
    /// Element border boxes in paint order, so the last one containing a point is the topmost.
    pub rects: Vec<NodeRect>,
    /// `position: fixed` content, in viewport coordinates (it does not scroll).
    pub fixed: Vec<Item>,
    pub fixed_links: Vec<LinkRect>,
    pub fixed_rects: Vec<NodeRect>,
    pub width: i32,
    pub height: i32,
    /// The page background, which covers the whole canvas (the root's, or else the body's).
    pub background: u32,
    /// Text the layout synthesised: list markers, generated content and form-control labels.
    pub generated_text: Vec<String>,
    /// One content hash per tile, row-major, computed once with the display list.
    pub tile_hashes: Vec<u64>,
    /// Every image address the laid out boxes use, so the embedder can fetch them.
    pub images: Vec<String>,
    /// The caret of the focused text control in page coordinates, if one is visible.
    pub caret: Option<(i32, i32, i32)>,
}

impl Layout {
    pub fn empty() -> Layout {
        Layout {
            items: Vec::new(),
            links: Vec::new(),
            rects: Vec::new(),
            fixed: Vec::new(),
            fixed_links: Vec::new(),
            fixed_rects: Vec::new(),
            width: 0,
            height: 0,
            background: 0,
            generated_text: Vec::new(),
            tile_hashes: Vec::new(),
            images: Vec::new(),
            caret: None,
        }
    }

    pub fn tile_hash(&self, id: TileId) -> Option<u64> {
        if id.x < 0 || id.y < 0 {
            return None;
        }
        let cols = (self.width.max(0) + TILE_SIZE - 1) / TILE_SIZE;
        if id.x >= cols {
            return None;
        }
        self.tile_hashes.get((id.y * cols + id.x) as usize).copied()
    }
}

/// The built-in font is monospaced and half as wide as it is tall.
pub fn cell_width(size: i32) -> i32 {
    ((size + 1) / 2).max(1)
}

pub(crate) fn px(value: f32) -> i32 {
    if value >= 0.0 { (value + 0.5) as i32 } else { (value - 0.5) as i32 }
}

/// Resolves a style length against a containing-block size; `auto` and keywords are 0.
pub(crate) fn len(length: crate::values::Length, base: i32) -> i32 {
    length.resolve(base).unwrap_or(0)
}

/// What layout needs to know besides the DOM and the styles.
pub struct Input<'a> {
    pub dom: &'a Dom,
    pub styles: &'a StyleEngine,
    pub fonts: &'a FontBook,
    pub width: i32,
    pub viewport_height: i32,
    pub interaction: &'a Interaction,
    /// The document address, used to resolve image sources.
    pub base: &'a str,
}

/// Cumulative opacity applied to emitted colours.
pub(crate) fn fade(color: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return color;
    }
    let a = (color >> 24) * u32::from(alpha) / 255;
    (a << 24) | (color & 0x00ff_ffff)
}

pub use block::TRACE_HEIGHTS;

pub fn layout(input: &Input, res: &mut dyn Resources) -> Layout {
    let tree = boxes::build(input);
    let mut cx = block::Cx::new(input, &tree, res);
    cx.run()
}

/// Layout plus a per-block height trace (`content_top`/`content_h`), for diagnostics.
pub fn layout_traced(input: &Input, res: &mut dyn Resources) -> (Layout, Vec<String>) {
    let tree = boxes::build(input);
    let mut cx = block::Cx::new(input, &tree, res);
    let out = cx.run();
    (out, core::mem::take(&mut cx.trace))
}

pub(crate) struct Finished {
    pub layer: Layer,
    pub fixed: Layer,
    pub height: i32,
    pub background: u32,
    pub generated_text: Vec<String>,
    pub images: Vec<String>,
    pub caret: Option<(i32, i32, i32)>,
}

pub(crate) fn finish(input: &Input, f: Finished) -> Layout {
    let tile_hashes = hash_layout(&f.layer.items, input.dom, &f.generated_text, input.width, f.height, f.background);
    Layout {
        items: f.layer.items,
        links: f.layer.links,
        rects: f.layer.rects,
        fixed: f.fixed.items,
        fixed_links: f.fixed.links,
        fixed_rects: f.fixed.rects,
        width: input.width,
        height: f.height,
        background: f.background,
        generated_text: f.generated_text,
        tile_hashes,
        images: f.images,
        caret: f.caret,
    }
}

/// Shared by the formatting contexts: the style of a box.
pub(crate) fn style_of<'a>(tree: &'a BoxTree, id: usize) -> &'a Style {
    &tree.boxes[id].style
}

pub(crate) type Map<K, V> = BTreeMap<K, V>;
