//! tinyweb: a tiny HTML and CSS rendering engine.
//!
//! `no_std` (needs `alloc`), no unsafe code in the engine itself. Parse a page, lay it
//! out for a width, paint it into any `&mut [u32]` framebuffer, and ask which link is under a point:
//!
//! ```
//! use tinyweb::{Canvas, NoResources, Page};
//! let mut page = Page::parse("<h1>Hello</h1><p>A <a href='/x'>link</a>.</p>", &mut NoResources);
//! page.layout(320, &mut NoResources);
//! let mut pixels = vec![0u32; 320 * 200];
//! let mut canvas = Canvas { pixels: &mut pixels, width: 320, height: 200 };
//! canvas.fill(0xffffff);
//! page.paint(&mut canvas, 0, 0, 320, 200, 0, &NoResources);
//! assert!(page.height() > 0);
//! ```

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod charset;
mod charset_tables;
mod colors;
pub mod css;
pub mod decode;
pub mod dom;
pub mod entities;
pub mod governor;
pub mod html;
pub mod layout;
pub mod net;
pub mod paint;
pub mod style;
pub mod text;
pub mod tile;
pub mod url;
pub mod values;

pub use decode::Raster;
pub use paint::Canvas;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

/// What the page needs from its surroundings. Everything is optional.
pub trait Resources {
    /// The text of an external stylesheet, given the `href` exactly as written in the page.
    fn stylesheet(&mut self, _href: &str) -> Option<String> {
        None
    }
    /// The natural size of an image, so layout can reserve its space.
    fn image_size(&mut self, _src: &str) -> Option<(i32, i32)> {
        None
    }
    /// The decoded pixels (`0xAARRGGBB`, row by row) of an image the embedder has loaded.
    fn image(&self, _src: &str) -> Option<(i32, i32, &[u32])> {
        None
    }
}

/// A `Resources` that provides nothing.
pub struct NoResources;

impl Resources for NoResources {}

/// An image cache: the embedder fetches the bytes (however it likes), the engine decodes them.
/// Keys are the `src` attributes exactly as written in the page. Embedders that also load
/// stylesheets wrap this and delegate the image methods to it.
pub struct Images {
    map: alloc::collections::BTreeMap<String, Option<decode::Raster>>,
    /// The encoded bytes each `src` was decoded from, so a page cache can keep a document and
    /// its resources without asking the network again.
    raw: alloc::collections::BTreeMap<String, Vec<u8>>,
    hits: core::cell::Cell<u32>,
    lookups: core::cell::Cell<u32>,
}

impl Images {
    pub fn new() -> Images {
        Images { map: alloc::collections::BTreeMap::new(), raw: alloc::collections::BTreeMap::new(), hits: core::cell::Cell::new(0), lookups: core::cell::Cell::new(0) }
    }

    /// Decodes `bytes` and stores the image under `src`; a `data:` URL is decoded from itself.
    /// Undecodable images are remembered as missing so they are not fetched twice.
    pub fn add(&mut self, src: &str, bytes: &[u8]) {
        if self.map.contains_key(src) {
            return;
        }
        self.raw.insert(src.to_string(), bytes.to_vec());
        self.map.insert(src.to_string(), decode::decode(bytes));
    }

    /// Handles one image source the way a browser would: inline `data:` or embedder-fetched bytes.
    /// `fetch` is only called for URLs that are not `data:`.
    pub fn load(&mut self, src: &str, mut fetch: impl FnMut() -> Option<Vec<u8>>) {
        if self.map.contains_key(src) {
            return;
        }
        let bytes = if src.starts_with("data:") { decode::data_url(src) } else { fetch() };
        match bytes {
            Some(bytes) => self.add(src, &bytes),
            None => {
                self.map.insert(src.to_string(), None);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.map.values().filter(|r| r.is_some()).count()
    }

    /// Whether `src` was already requested (including a failed lookup).
    pub fn has(&self, src: &str) -> bool {
        self.map.contains_key(src)
    }

    /// The source strings already looked up, including failed ones.
    pub fn sources(&self) -> Vec<String> {
        self.map.keys().cloned().collect()
    }

    /// Encoded bytes for every image, so a page cache can restore without the network.
    pub fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        self.raw.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn restore(&mut self, entries: &[(String, Vec<u8>)]) {
        for (src, bytes) in entries {
            self.add(src, bytes);
        }
    }

    /// Total decoded pixels (for embedder budget decisions).
    pub fn decoded_pixels(&self) -> usize {
        self.map.values().flatten().map(|r| r.width as usize * r.height as usize).sum()
    }
}

impl Default for Images {
    fn default() -> Images {
        Images::new()
    }
}

impl Resources for Images {
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> {
        self.map.get(src)?.as_ref().map(|r| (r.width, r.height))
    }
    fn image(&self, src: &str) -> Option<(i32, i32, &[u32])> {
        self.lookups.set(self.lookups.get() + 1);
        if self.map.get(src).is_some_and(|r| r.is_some()) {
            self.hits.set(self.hits.get() + 1);
        }
        let raster = self.map.get(src)?.as_ref()?;
        Some((raster.width, raster.height, &raster.pixels))
    }
}

impl governor::Cache for Images {
    /// Decoded rasters dominate: width x height x 4 bytes each.
    fn size(&self) -> usize {
        self.map.values().flatten().map(|r| r.pixels.len() * 4).sum()
    }
    fn hit_rate(&self) -> u32 {
        let lookups = self.lookups.get();
        if lookups == 0 { 0 } else { self.hits.get() * 1000 / lookups }
    }
    /// A decode plus, usually, a network fetch: the costliest cache in the engine.
    fn rebuild_cost(&self) -> u32 {
        100
    }
    /// Evicts whole images, largest first, until the budget is met. Decoding again is
    /// expensive but correct; nothing references the pixels between frames.
    fn shrink_to(&mut self, bytes: usize) {
        let mut sizes: Vec<(usize, alloc::string::String)> = self
            .map
            .iter()
            .filter_map(|(src, r)| r.as_ref().map(|r| (r.pixels.len() * 4, src.clone())))
            .collect();
        sizes.sort();
        let mut total = self.size();
        for (size, src) in sizes.into_iter().rev() {
            if total <= bytes {
                break;
            }
            self.map.remove(&src);
            self.raw.remove(&src);
            total -= size;
        }
    }
}

/// Keys the page edits form controls with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Enter,
    Tab,
    ShiftTab,
    Escape,
    SelectAll,
}

/// What a key press or click did, beyond changing the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    /// Something on the page changed and needs a refresh.
    Changed,
    /// Follow this link (as written in the page).
    Navigate(String),
    /// Submit this form, optionally from a submit button.
    Submit { form: NodeId, submitter: Option<NodeId> },
    /// The focus moved to this control.
    Focus(NodeId),
    /// A `select` wants its option list shown.
    OpenSelect(NodeId),
}

/// A form submission ready to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Submission {
    pub method: String,
    pub url: String,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
}

use dom::NodeId;

fn absolutize_urls(css: &str, base: &str) -> String {
    if base.is_empty() || !css.contains("url(") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("url(") {
        out.push_str(&rest[..at + 4]);
        let after = &rest[at + 4..];
        let Some(close) = after.find(')') else {
            rest = after;
            break;
        };
        let inner = after[..close].trim();
        let (quote, bare) = match inner.chars().next() {
            Some(q @ ('"' | '\'')) => (Some(q), inner.trim_matches(q)),
            _ => (None, inner),
        };
        if bare.starts_with("data:") || bare.starts_with('#') || bare.is_empty() {
            out.push_str(&after[..close]);
        } else {
            let resolved = url::resolve(base, bare);
            match quote {
                Some(q) => {
                    out.push(q);
                    out.push_str(&resolved);
                    out.push(q);
                }
                None => out.push_str(&resolved),
            }
        }
        rest = &after[close..];
    }
    out.push_str(rest);
    out
}

pub struct Page {
    dom: dom::Dom,
    /// The text of every stylesheet in cascade order, with its base address.
    css: Vec<String>,
    engine: style::StyleEngine,
    layout: layout::Layout,
    title: String,
    viewport_height: i32,
    width: i32,
    fonts: text::FontBook,
    tiles: RefCell<tile::TileStore>,
    interaction: layout::Interaction,
    base: String,
    options: html::ParseOptions,
    /// The layout no longer matches the DOM or the interaction state.
    stale: bool,
}

impl Page {
    /// Parses HTML and fetches the external stylesheets it links to.
    pub fn parse(source: &str, res: &mut dyn Resources) -> Page {
        Page::parse_with("", source, html::ParseOptions::default(), res)
    }

    /// Parses HTML found at `base` (so relative addresses resolve against it).
    pub fn parse_with(base: &str, source: &str, options: html::ParseOptions, res: &mut dyn Resources) -> Page {
        let dom = html::parse_with(source, &options);
        let mut page = Page {
            dom,
            css: Vec::new(),
            engine: style::StyleEngine::new(Vec::new(), (800.0, 600.0), options.scripting),
            layout: layout::Layout::empty(),
            title: String::new(),
            viewport_height: 600,
            width: 0,
            fonts: text::FontBook::new(),
            tiles: RefCell::new(tile::TileStore::new(tile::DEFAULT_TILE_BUDGET)),
            interaction: layout::Interaction::default(),
            base: base.to_string(),
            options,
            stale: true,
        };
        page.collect_css(res);
        page.update_title();
        page
    }

    fn update_title(&mut self) {
        self.title = self.dom.find("title").map(|t| self.dom.text_content(t).split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    }

    /// The document address, as given to `parse_with` or `set_base`.
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn set_base(&mut self, base: &str) {
        self.base = base.to_string();
    }

    pub fn parse_options(&self) -> html::ParseOptions {
        self.options
    }

    /// Gathers the text of `<style>` elements and linked and imported sheets, in document order.
    pub fn collect_css(&mut self, res: &mut dyn Resources) {
        let mut css = Vec::new();
        let base = match self.dom.find("base").and_then(|b| self.dom.attr(b, "href")) {
            Some(href) => url::resolve(&self.base, href),
            None => self.base.clone(),
        };
        for id in self.dom.descendants(dom::ROOT) {
            match self.dom.tag(id) {
                Some("style") => {
                    if self.dom.attr(id, "media").is_none_or(|m| !m.trim().eq_ignore_ascii_case("print")) {
                        css.push(absolutize_urls(&self.dom.text_content(id), &base));
                    }
                }
                Some("link") if self.dom.attr(id, "rel").is_some_and(|r| r.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("stylesheet"))) && !self.dom.has_attr(id, "disabled") => {
                    if self.dom.attr(id, "media").is_some_and(|m| m.trim().eq_ignore_ascii_case("print")) {
                        continue;
                    }
                    if let Some(href) = self.dom.attr(id, "href") {
                        let address = url::resolve(&base, href);
                        self.load_sheet(&address, res, &mut css, 0);
                    }
                }
                _ => {}
            }
        }
        self.css = css;
        self.stale = true;
    }

    fn load_sheet(&self, address: &str, res: &mut dyn Resources, out: &mut Vec<String>, depth: u8) {
        let Some(text) = res.stylesheet(address) else { return };
        let text = absolutize_urls(&text, address);
        if depth < 3 {
            let media = css::Media { width: self.width.max(320), height: self.viewport_height, scripting: self.options.scripting };
            let sheet = css::parse_stylesheet(&text, &media);
            for import in sheet.imports.iter().take(8) {
                self.load_sheet(&url::resolve(address, import), res, out, depth + 1);
            }
        }
        out.push(text);
    }

    fn build_engine(&mut self, width: i32) {
        let media = css::Media { width, height: self.viewport_height, scripting: self.options.scripting };
        let sheets: Vec<css::Stylesheet> = self.css.iter().map(|text| css::parse_stylesheet(text, &media)).collect();
        self.engine = style::StyleEngine::new(sheets, (width as f32, self.viewport_height as f32), self.options.scripting);
        self.restyle_all();
    }

    fn match_cx(&self) -> css::MatchCx {
        css::MatchCx { hover: self.interaction.hover, active: self.interaction.active, focus: self.interaction.focus }
    }

    fn restyle_all(&mut self) {
        let cx = self.match_cx();
        self.engine.compute_all(&self.dom, &cx);
    }

    fn relayout(&mut self, res: &mut dyn Resources) {
        let input = layout::Input { dom: &self.dom, styles: &self.engine, fonts: &self.fonts, width: self.width, viewport_height: self.viewport_height, interaction: &self.interaction, base: &self.base };
        self.layout = layout::layout(&input, res);
        // Tiles are content hashed: `paint` re-rasterises only the ones whose display items
        // changed, so a hover restyle repaints a few tiles instead of the whole viewport.
        self.stale = false;
    }

    /// Diagnostic: re-runs layout with height tracing on and returns one `node/ctop/ch/cbh`
    /// line per block, for bisecting height-propagation bugs.
    pub fn height_trace(&mut self, res: &mut dyn Resources) -> Vec<String> {
        layout::TRACE_HEIGHTS.store(true, core::sync::atomic::Ordering::Relaxed);
        let input = layout::Input { dom: &self.dom, styles: &self.engine, fonts: &self.fonts, width: self.width, viewport_height: self.viewport_height, interaction: &self.interaction, base: &self.base };
        let (_, trace) = layout::layout_traced(&input, res);
        layout::TRACE_HEIGHTS.store(false, core::sync::atomic::Ordering::Relaxed);
        trace
    }

    /// Styles and lays the page out for a viewport `width` pixels wide.
    pub fn layout(&mut self, width: i32, res: &mut dyn Resources) {
        self.width = width;
        self.dom.take_touched();
        self.build_engine(width);
        self.relayout(res);
    }

    /// Brings the layout up to date after DOM mutations or interaction changes. Returns whether
    /// anything was redone.
    pub fn refresh(&mut self, res: &mut dyn Resources) -> bool {
        if self.width == 0 {
            return false;
        }
        let touched = self.dom.take_touched();
        if touched.as_ref().is_some_and(|t| t.is_empty()) && !self.stale {
            return false;
        }
        match touched {
            None => {
                self.collect_css(res);
                self.build_engine(self.width);
            }
            Some(touched) => {
                let sheet_change = touched.iter().any(|t| match *t {
                    dom::Touch::Attr(n) | dom::Touch::Children(n) | dom::Touch::Text(n) => {
                        let mut up = Some(n);
                        let mut hit = false;
                        while let Some(id) = up {
                            if matches!(self.dom.tag(id), Some("style" | "link")) {
                                hit = true;
                                break;
                            }
                            up = self.dom.nodes[id].parent;
                        }
                        hit
                    }
                });
                if sheet_change {
                    self.collect_css(res);
                    self.build_engine(self.width);
                } else {
                    let mut roots: Vec<NodeId> = Vec::new();
                    for t in &touched {
                        match *t {
                            dom::Touch::Attr(n) => roots.push(n),
                            dom::Touch::Children(n) => roots.push(n),
                            dom::Touch::Text(_) => {}
                        }
                    }
                    if self.engine.index.structural {
                        for r in roots.clone() {
                            if let Some(p) = self.dom.nodes[r].parent {
                                roots.push(p);
                            }
                        }
                    }
                    roots.retain(|&r| self.dom.is_connected(r));
                    roots.sort_unstable();
                    roots.dedup();
                    // A root inside another root is restyled with it.
                    let all = roots.clone();
                    roots.retain(|&r| !all.iter().any(|&o| o != r && self.dom.contains(o, r)));
                    let cx = self.match_cx();
                    self.engine.recompute(&self.dom, &roots, &cx);
                }
            }
        }
        self.update_title();
        self.relayout(res);
        true
    }

    /// Marks the layout stale so the next `refresh` redoes it (after interaction state changed).
    pub fn invalidate(&mut self) {
        self.stale = true;
    }

    pub fn is_stale(&self) -> bool {
        self.stale || self.dom.has_pending_changes()
    }

    /// The height of the window the page is shown in, for `vh` units. Set it before `layout`.
    pub fn set_viewport_height(&mut self, height: i32) {
        self.viewport_height = height;
    }

    pub fn viewport_height(&self) -> i32 {
        self.viewport_height
    }

    /// Mutable access to the fonts, so the embedder can install typefaces before `layout`.
    pub fn fonts_mut(&mut self) -> &mut text::FontBook {
        &mut self.fonts
    }

    /// The installed typefaces, for embedders that paint the display list directly.
    pub fn fonts(&self) -> &text::FontBook {
        &self.fonts
    }

    /// Takes the fonts out of the page (leaving none), so one set of typefaces can move from
    /// page to page as the user navigates instead of being loaded again for every page.
    pub fn take_fonts(&mut self) -> text::FontBook {
        self.tiles.borrow_mut().clear();
        core::mem::take(&mut self.fonts)
    }

    /// Installs a fontbook moved over from another page or freshly loaded.
    pub fn install_fonts(&mut self, fonts: text::FontBook) {
        self.fonts = fonts;
        self.tiles.borrow_mut().clear();
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn node_count(&self) -> usize {
        self.dom.len()
    }

    pub fn dom(&self) -> &dom::Dom {
        &self.dom
    }

    /// Mutable DOM access. Mutations are logged; call `refresh` to restyle and relayout.
    pub fn dom_mut(&mut self) -> &mut dom::Dom {
        &mut self.dom
    }

    pub fn style(&self, node: NodeId) -> &style::Style {
        self.engine.style(node)
    }

    pub fn interaction(&self) -> &layout::Interaction {
        &self.interaction
    }

    /// The height of the whole page after `layout`.
    pub fn height(&self) -> i32 {
        self.layout.height
    }

    pub fn display_list(&self) -> &layout::Layout {
        &self.layout
    }

    /// The source text a display item points at. For a DOM range this is the text node's own
    /// slice; generated labels resolve from the layout arena.
    pub fn text(&self, text: &layout::TextRef) -> &str {
        text.resolve(&self.dom, &self.layout.generated_text)
    }

    /// The characters a text item actually paints, after whitespace and case transforms.
    pub fn display_text(&self, item: &layout::Item) -> Option<String> {
        let layout::Item::Text { text, transform, preformatted, .. } = item else {
            return None;
        };
        let source = self.text(text);
        let mut out = String::new();
        text::for_each_display_char(source, *transform, *preformatted, |c| out.push(c));
        Some(out)
    }

    /// Paints into the rectangle `(x, y, w, h)` of the canvas, starting `scroll` pixels down the page.
    /// Visible tiles are reused until the display list changes, so scrolling is a blit.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&self, canvas: &mut Canvas, x: i32, y: i32, w: i32, h: i32, scroll: i32, res: &dyn Resources) {
        let mut tiles = self.tiles.borrow_mut();
        paint::paint_tiled(&self.layout, &self.dom, canvas, x, y, w, h, scroll, res, &self.fonts, &mut tiles);
    }

    /// Counters for the tile cache since the last layout.
    pub fn tile_stats(&self) -> tile::TileStats {
        self.tiles.borrow().stats()
    }

    /// Changes the tile cache budget, evicting immediately if the new budget is smaller.
    pub fn set_tile_budget(&self, bytes: usize) {
        self.tiles.borrow_mut().set_budget(bytes);
    }

    /// Drops cached tiles after a resource change that did not go through `layout`.
    pub fn invalidate_tiles(&self) {
        self.tiles.borrow_mut().clear();
    }

    /// The `href` of the link under a point given in page coordinates.
    pub fn link_at(&self, x: i32, y: i32) -> Option<&str> {
        self.layout.links.iter().rev().find(|l| x >= l.x && x < l.x + l.w && y >= l.y && y < l.y + l.h).map(|l| l.href.as_str())
    }

    /// The topmost element under a point: `(x, y)` in viewport coordinates, with the page scrolled
    /// down by `scroll`. Fixed content is tested first.
    /// The deepest node whose box contains the point. Rect insertion order is not paint order
    /// for nested inline boxes - a `<span>` wrapping an `<a>` can land in the list after its
    /// child, so the first match in reverse order is often an ancestor, which made links that
    /// wrap any inline markup unclickable. Depth wins because a nested element is always above
    /// its ancestors; ties fall back to insertion order so overlapping siblings still resolve
    /// the way they painted.
    pub fn hit_test(&self, x: i32, y: i32, scroll: i32) -> Option<NodeId> {
        let inside = |r: &layout::NodeRect, py: i32| x >= r.x && x < r.x + r.w && py >= r.y && py < r.y + r.h;
        let depth = |mut n: NodeId| {
            let mut d = 0u32;
            while let Some(p) = self.dom.nodes[n].parent {
                d += 1;
                n = p;
            }
            d
        };
        let pick = |rects: &[layout::NodeRect], py: i32| {
            let mut best: Option<(u32, usize, NodeId)> = None;
            for (i, r) in rects.iter().enumerate() {
                if !inside(r, py) {
                    continue;
                }
                let d = depth(r.node);
                if best.is_none_or(|(bd, bi, _)| d > bd || (d == bd && i > bi)) {
                    best = Some((d, i, r.node));
                }
            }
            best.map(|(_, _, n)| n)
        };
        pick(&self.layout.fixed_rects, y).or_else(|| pick(&self.layout.rects, y + scroll))
    }

    /// The border box of an element in page coordinates.
    pub fn rect_of(&self, node: NodeId) -> Option<(i32, i32, i32, i32)> {
        self.layout.rects.iter().rev().chain(self.layout.fixed_rects.iter().rev()).find(|r| r.node == node).map(|r| (r.x, r.y, r.w, r.h))
    }

    /// The images the page asks for (boxes that were laid out), so the embedder can fetch them.
    pub fn image_sources(&self) -> Vec<String> {
        self.layout.images.clone()
    }

    // ---- interaction ----------------------------------------------------------------------------

    fn text_control(&self, node: NodeId) -> bool {
        match self.dom.tag(node) {
            Some("textarea") => true,
            Some("input") => !matches!(self.dom.attr(node, "type").map(|t| t.to_ascii_lowercase()).as_deref(), Some("checkbox" | "radio" | "submit" | "button" | "reset" | "hidden" | "image" | "file" | "range" | "color")),
            _ => false,
        }
    }

    pub fn is_focusable(&self, node: NodeId) -> bool {
        let Some(tag) = self.dom.tag(node) else { return false };
        if self.dom.has_attr(node, "disabled") || self.engine.style(node).display == style::Display::None {
            return false;
        }
        match tag {
            "input" => self.dom.attr(node, "type").is_none_or(|t| !t.eq_ignore_ascii_case("hidden")),
            "textarea" | "select" | "button" => true,
            "a" => self.dom.has_attr(node, "href"),
            _ => self.dom.attr(node, "tabindex").is_some_and(|t| t.trim().parse::<i32>().is_ok_and(|n| n >= 0)),
        }
    }

    pub fn set_focus(&mut self, node: Option<NodeId>) {
        if self.interaction.focus == node {
            return;
        }
        self.interaction.focus = node;
        self.interaction.selection = None;
        self.interaction.caret = node.map_or(0, |n| if self.text_control(n) { self.dom.value(n).chars().count() } else { 0 });
        self.stale = true;
    }

    /// Restyles only what a hover change can affect. A node is `:hover` when the pointer is over
    /// it or a descendant, so exactly the ancestors of the old and new nodes change state: their
    /// own styles are recomputed shallowly (parents first) and the deepest common ancestor's
    /// subtree is recomputed in full, because inherited values and descendant selectors below it
    /// may follow. The rest of the page keeps its styles, so a pointer crossing a list of links
    /// costs one small subtree instead of a restyle of every node.
    pub fn set_hover(&mut self, node: Option<NodeId>) {
        if self.interaction.hover == node {
            return;
        }
        let old = core::mem::replace(&mut self.interaction.hover, node);
        self.restyle_dynamic(old, node, css::DynamicState::Hover);
    }

    /// The highest ancestor (or the node) that a dynamic selector could style. Restyling stops
    /// there: everything below it may inherit or be matched by a descendant selector, nothing
    /// above it can change.
    fn dynamic_root(&self, node: NodeId, state: css::DynamicState) -> Option<NodeId> {
        let mut found = None;
        let mut up = Some(node);
        while let Some(n) = up {
            if n == dom::ROOT {
                break;
            }
            if self.engine.index.dynamic_candidate(&self.dom, n, state) {
                found = Some(n);
            }
            up = self.dom.nodes[n].parent;
        }
        // When a rule hangs a sibling off the state compound (`.x:hover + .y`), the restyle
        // reaches outside the element's subtree, so the parent has to be recomputed as well.
        if let (Some(root), true) = (found, self.engine.index.dynamic_sibling(state)) {
            if let Some(parent) = self.dom.nodes[root].parent.filter(|&p| p != dom::ROOT) {
                found = Some(parent);
            }
        }
        found
    }

    fn restyle_dynamic(&mut self, old: Option<NodeId>, new: Option<NodeId>, state: css::DynamicState) {
        if !self.engine.index.dynamic {
            return;
        }
        let old_root = old.and_then(|n| self.dynamic_root(n, state));
        let new_root = new.and_then(|n| self.dynamic_root(n, state));
        let root = match (old_root, new_root) {
            (Some(a), Some(b)) => self.dom.common_ancestor(a, b).unwrap_or(a),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return,
        };
        let mut ancestors: Vec<NodeId> = Vec::new();
        let mut up = self.dom.nodes[root].parent;
        while let Some(p) = up {
            if p != dom::ROOT {
                ancestors.push(p);
            }
            up = self.dom.nodes[p].parent;
        }
        let cx = self.match_cx();
        self.engine.recompute_shallow(&self.dom, &ancestors, &cx);
        self.engine.recompute(&self.dom, &[root], &cx);
        self.stale = true;
    }

    pub fn set_active(&mut self, node: Option<NodeId>) {
        if self.interaction.active != node {
            let old = core::mem::replace(&mut self.interaction.active, node);
            self.restyle_dynamic(old, node, css::DynamicState::Active);
        }
    }

    /// The caret position (character index) whose edge is nearest page x coordinate `x`.
    fn caret_at(&self, node: NodeId, x: i32) -> usize {
        let value = self.dom.value(node);
        let Some((rx, _, _, _)) = self.rect_of(node) else { return value.chars().count() };
        let s = self.engine.style(node);
        let size = s.font_size.max(1.0) as i32;
        let left = rx + s.border[3] as i32 + match s.padding[3] { values::Length::Px(p) => p as i32, _ => 0 };
        let face = text::Face::pick(s.bold, s.mono);
        let mut width = 0;
        for (i, c) in value.chars().enumerate() {
            let w = self.fonts.measure(c.encode_utf8(&mut [0; 4]), size, face).unwrap_or((size + 1) / 2);
            if left + width + w / 2 >= x {
                return i;
            }
            width += w;
        }
        value.chars().count()
    }

    /// What clicking `node` (at page x `x`) does by default: focus, toggle, follow, submit.
    pub fn default_action(&mut self, node: NodeId, x: i32) -> Action {
        let mut up = Some(node);
        while let Some(id) = up {
            let tag = self.dom.tag(id).unwrap_or("");
            match tag {
                "a" if self.dom.has_attr(id, "href") => return Action::Navigate(self.dom.attr(id, "href").unwrap_or("").to_string()),
                "label" => {
                    let target = match self.dom.attr(id, "for") {
                        Some(f) => self.dom.get_element_by_id(f),
                        None => self.dom.descendants(id).into_iter().find(|&n| matches!(self.dom.tag(n), Some("input" | "textarea" | "select"))),
                    };
                    if let Some(t) = target.filter(|&t| !self.dom.has_attr(t, "disabled")) {
                        return self.default_action(t, x);
                    }
                    return Action::None;
                }
                "button" | "input" => {
                    if self.dom.has_attr(id, "disabled") {
                        return Action::None;
                    }
                    let kind = if tag == "button" { self.dom.attr(id, "type").unwrap_or("submit").to_ascii_lowercase() } else { self.dom.attr(id, "type").unwrap_or("text").to_ascii_lowercase() };
                    match kind.as_str() {
                        "checkbox" => {
                            let on = !self.dom.checked(id);
                            self.dom.set_checked(id, on);
                            self.set_focus(Some(id));
                            return Action::Changed;
                        }
                        "radio" => {
                            self.dom.set_checked(id, true);
                            self.set_focus(Some(id));
                            return Action::Changed;
                        }
                        "submit" | "image" => {
                            if let Some(form) = self.dom.form_of(id) {
                                return Action::Submit { form, submitter: Some(id) };
                            }
                            return Action::None;
                        }
                        "reset" => {
                            if let Some(form) = self.dom.form_of(id) {
                                self.reset_form(form);
                                return Action::Changed;
                            }
                            return Action::None;
                        }
                        "button" | "range" | "color" | "file" | "hidden" => return Action::None,
                        _ => {
                            self.set_focus(Some(id));
                            self.interaction.caret = self.caret_at(id, x);
                            self.interaction.selection = None;
                            self.stale = true;
                            return Action::Focus(id);
                        }
                    }
                }
                "textarea" => {
                    if self.dom.has_attr(id, "disabled") {
                        return Action::None;
                    }
                    self.set_focus(Some(id));
                    self.interaction.caret = self.dom.value(id).chars().count();
                    self.stale = true;
                    return Action::Focus(id);
                }
                "select" => {
                    if self.dom.has_attr(id, "disabled") {
                        return Action::None;
                    }
                    self.set_focus(Some(id));
                    return Action::OpenSelect(id);
                }
                _ => {}
            }
            up = self.dom.nodes[id].parent;
        }
        self.set_focus(None);
        Action::None
    }

    fn reset_form(&mut self, form: NodeId) {
        for id in self.dom.descendants(form) {
            match self.dom.tag(id) {
                Some("input" | "textarea") => {
                    let default = if self.dom.tag(id) == Some("textarea") { self.dom.text_content(id) } else { self.dom.attr(id, "value").unwrap_or("").to_string() };
                    self.dom.set_value(id, &default);
                    let on = self.dom.has_attr(id, "checked");
                    self.dom.set_checked(id, on);
                }
                _ => {}
            }
        }
    }

    /// Applies a key to the focused control.
    pub fn key(&mut self, key: Key) -> Action {
        let Some(node) = self.interaction.focus else {
            return Action::None;
        };
        match key {
            Key::Tab | Key::ShiftTab => {
                let order: Vec<NodeId> = self.dom.descendants(dom::ROOT).into_iter().filter(|&n| self.is_focusable(n)).collect();
                if order.is_empty() {
                    return Action::None;
                }
                let at = order.iter().position(|&n| n == node);
                let next = match (at, key == Key::Tab) {
                    (Some(i), true) => order[(i + 1) % order.len()],
                    (Some(i), false) => order[(i + order.len() - 1) % order.len()],
                    (None, _) => order[0],
                };
                self.set_focus(Some(next));
                return Action::Focus(next);
            }
            Key::Escape => {
                self.set_focus(None);
                return Action::Changed;
            }
            _ => {}
        }
        if !self.text_control(node) {
            if key == Key::Enter {
                let kind = self.dom.attr(node, "type").unwrap_or("").to_ascii_lowercase();
                let pressable = self.dom.tag(node) == Some("button") || (self.dom.tag(node) == Some("input") && matches!(kind.as_str(), "submit" | "image" | "reset" | "button"));
                if pressable || self.dom.tag(node) == Some("a") {
                    return self.default_action(node, 0);
                }
                if self.dom.tag(node) == Some("input") {
                    if let Some(form) = self.dom.form_of(node) {
                        return Action::Submit { form, submitter: None };
                    }
                }
                return Action::None;
            }
            if key == Key::Char(' ') && matches!(self.dom.tag(node), Some("button" | "input" | "select")) {
                return self.default_action(node, 0);
            }
            if let (Some("select"), Key::Up | Key::Down) = (self.dom.tag(node), key) {
                let options = self.dom.options(node);
                if let Some(cur) = self.dom.selected_option(node).and_then(|o| options.iter().position(|&x| x == o)) {
                    let next = if key == Key::Down { (cur + 1).min(options.len() - 1) } else { cur.saturating_sub(1) };
                    self.dom.select_option(node, options[next]);
                    return Action::Changed;
                }
            }
            return Action::None;
        }
        let multiline = self.dom.tag(node) == Some("textarea");
        let mut chars: Vec<char> = self.dom.value(node).chars().collect();
        let mut caret = self.interaction.caret.min(chars.len());
        let mut changed = false;
        let selection = self.interaction.selection.take();
        match key {
            Key::SelectAll => {
                self.interaction.selection = Some((0, chars.len())).filter(|(a, b)| a < b);
                caret = chars.len();
            }
            Key::Char(c) => {
                if let Some((a, b)) = selection {
                    chars.drain(a..b);
                    caret = a;
                }
                chars.insert(caret, c);
                caret += 1;
                changed = true;
            }
            Key::Backspace => {
                if let Some((a, b)) = selection {
                    chars.drain(a..b);
                    caret = a;
                    changed = true;
                } else if caret > 0 {
                    chars.remove(caret - 1);
                    caret -= 1;
                    changed = true;
                }
            }
            Key::Delete => {
                if let Some((a, b)) = selection {
                    chars.drain(a..b);
                    caret = a;
                    changed = true;
                } else if caret < chars.len() {
                    chars.remove(caret);
                    changed = true;
                }
            }
            Key::Left => caret = selection.map_or(caret.saturating_sub(1), |(a, _)| a),
            Key::Right => caret = selection.map_or((caret + 1).min(chars.len()), |(_, b)| b),
            Key::Home => caret = if multiline { chars[..caret].iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1) } else { 0 },
            Key::End => caret = if multiline { chars[caret..].iter().position(|&c| c == '\n').map_or(chars.len(), |p| caret + p) } else { chars.len() },
            Key::Up | Key::Down if multiline => {
                let line_start = chars[..caret].iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1);
                let col = caret - line_start;
                if key == Key::Up {
                    if line_start > 0 {
                        let prev_start = chars[..line_start - 1].iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1);
                        caret = (prev_start + col).min(line_start - 1);
                    }
                } else if let Some(p) = chars[caret..].iter().position(|&c| c == '\n') {
                    let next_start = caret + p + 1;
                    let next_end = chars[next_start..].iter().position(|&c| c == '\n').map_or(chars.len(), |q| next_start + q);
                    caret = (next_start + col).min(next_end);
                }
            }
            Key::Enter => {
                if multiline {
                    if let Some((a, b)) = selection {
                        chars.drain(a..b);
                        caret = a;
                    }
                    chars.insert(caret, '\n');
                    caret += 1;
                    changed = true;
                } else if let Some(form) = self.dom.form_of(node) {
                    return Action::Submit { form, submitter: None };
                }
            }
            _ => {}
        }
        self.interaction.caret = caret;
        self.stale = true;
        if changed {
            let value: String = chars.into_iter().collect();
            self.dom.set_value(node, &value);
            return Action::Changed;
        }
        Action::None
    }

    /// Inserts pasted text at the caret of the focused text control.
    pub fn paste(&mut self, text: &str) -> Action {
        let mut changed = Action::None;
        for c in text.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t') {
            if self.dom.tag(self.interaction.focus.unwrap_or(0)) != Some("textarea") && (c == '\n' || c == '\t') {
                continue;
            }
            let r = self.key(if c == '\n' { Key::Enter } else { Key::Char(c) });
            if r == Action::Changed {
                changed = r;
            }
        }
        changed
    }

    /// Builds the request a form submission sends.
    pub fn submission(&self, form: NodeId, submitter: Option<NodeId>) -> Submission {
        let dom = &self.dom;
        let method = submitter.and_then(|s| dom.attr(s, "formmethod")).or_else(|| dom.attr(form, "method")).unwrap_or("get").to_ascii_lowercase();
        let action = submitter.and_then(|s| dom.attr(s, "formaction")).or_else(|| dom.attr(form, "action")).unwrap_or("");
        let target = if action.trim().is_empty() { self.base.clone() } else { url::resolve(&self.base, action) };
        let pairs = dom.form_data(form, submitter);
        let query = dom::encode_pairs(&pairs);
        if method == "post" {
            Submission { method: "POST".to_string(), url: target.split('#').next().unwrap_or("").to_string(), body: Some(query.into_bytes()), content_type: Some("application/x-www-form-urlencoded".to_string()) }
        } else {
            let base = target.split(['?', '#']).next().unwrap_or("");
            Submission { method: "GET".to_string(), url: if query.is_empty() { base.to_string() } else { alloc::format!("{base}?{query}") }, body: None, content_type: None }
        }
    }

    /// Text of the form control's current selection (for copying), if any.
    pub fn selected_text(&self) -> Option<String> {
        let node = self.interaction.focus?;
        let (a, b) = self.interaction.selection?;
        Some(self.dom.value(node).chars().skip(a).take(b - a).collect())
    }
}
