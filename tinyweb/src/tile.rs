//! Immutable, content-hashed raster tiles.
//!
//! The display list is rasterized in page-coordinate tiles. A tile's hash is computed once when
//! layout builds the display list; painting only compares hashes and blits cached pixels. Tiles
//! are opaque and start from the same white backdrop the app and render example use. The GPU seam
//! is the single `TileRef` type, with no GPU implementation behind it yet.

use crate::dom::Dom;
use crate::layout::{Item, TextRef};
use crate::style::Transform;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

/// Tiles are square in page coordinates. A viewport of 800x600 touches at most 12 of them.
pub const TILE_SIZE: i32 = 256;

/// The default cache budget: 8 MiB, enough for about 32 full tiles.
pub const DEFAULT_TILE_BUDGET: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TileId {
    pub x: i32,
    pub y: i32,
}

impl TileId {
    pub fn new(x: i32, y: i32) -> TileId {
        TileId { x, y }
    }
}

/// The GPU seam: a tile is either CPU pixels or a handle owned by a future GPU compositor.
pub enum TileRef {
    Cpu(Rc<[u32]>),
    Gpu(u64),
}

pub struct Tile {
    pub id: TileId,
    pub hash: u64,
    pub width: i32,
    pub height: i32,
    pub pixels: TileRef,
    last_used: u64,
}

impl Tile {
    pub fn cpu_pixels(&self) -> Option<&[u32]> {
        match &self.pixels {
            TileRef::Cpu(pixels) => Some(pixels),
            TileRef::Gpu(_) => None,
        }
    }

    fn bytes(&self) -> usize {
        match &self.pixels {
            TileRef::Cpu(pixels) => pixels.len() * 4,
            TileRef::Gpu(_) => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileStats {
    pub tiles: usize,
    pub bytes: usize,
    pub rendered: u64,
    pub reused: u64,
    pub evicted: u64,
}

pub struct TileStore {
    tiles: BTreeMap<TileId, Tile>,
    budget: usize,
    bytes: usize,
    clock: u64,
    rendered: u64,
    reused: u64,
    evicted: u64,
    lookups: Cell<u32>,
    hits: Cell<u32>,
}

impl TileStore {
    pub fn new(budget: usize) -> TileStore {
        TileStore {
            tiles: BTreeMap::new(),
            budget,
            bytes: 0,
            clock: 0,
            rendered: 0,
            reused: 0,
            evicted: 0,
            lookups: Cell::new(0),
            hits: Cell::new(0),
        }
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn stats(&self) -> TileStats {
        TileStats { tiles: self.tiles.len(), bytes: self.bytes, rendered: self.rendered, reused: self.reused, evicted: self.evicted }
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.evict();
    }

    fn evict_to(&mut self, bytes: usize) {
        while self.bytes > bytes {
            let oldest = self.tiles.iter().min_by_key(|(_, tile)| tile.last_used).map(|(id, _)| *id);
            let Some(id) = oldest else {
                break;
            };
            if let Some(tile) = self.tiles.remove(&id) {
                self.bytes -= tile.bytes();
                self.evicted += 1;
            }
        }
    }

    /// Clears every tile and the counters. Called when a new layout invalidates the display list.
    pub fn clear(&mut self) {
        self.tiles.clear();
        self.bytes = 0;
        self.clock = 0;
        self.rendered = 0;
        self.reused = 0;
        self.evicted = 0;
        self.lookups.set(0);
        self.hits.set(0);
    }

    /// Returns a cached tile only if its content hash matches. A stale tile is dropped.
    pub fn get(&mut self, id: TileId, hash: u64) -> Option<&Tile> {
        self.lookups.set(self.lookups.get() + 1);
        if self.tiles.get(&id).is_some_and(|tile| tile.hash == hash) {
            self.hits.set(self.hits.get() + 1);
            self.reused += 1;
            let clock = self.next_clock();
            let tile = self.tiles.get_mut(&id).expect("the tile was just found");
            tile.last_used = clock;
            return Some(tile);
        }
        if let Some(tile) = self.tiles.remove(&id) {
            self.bytes -= tile.bytes();
        }
        None
    }

    /// Looks up without counting a hit, for the tile that was just inserted.
    pub fn peek(&self, id: TileId, hash: u64) -> Option<&Tile> {
        self.tiles.get(&id).filter(|tile| tile.hash == hash)
    }

    pub fn insert(&mut self, id: TileId, hash: u64, width: i32, height: i32, pixels: Rc<[u32]>) {
        if width <= 0 || height <= 0 || pixels.len() != (i64::from(width) * i64::from(height)) as usize {
            return;
        }
        if let Some(old) = self.tiles.remove(&id) {
            self.bytes -= old.bytes();
        }
        let clock = self.next_clock();
        let tile = Tile { id, hash, width, height, pixels: TileRef::Cpu(pixels), last_used: clock };
        self.bytes += tile.bytes();
        self.rendered += 1;
        self.tiles.insert(id, tile);
        self.evict();
    }

    fn next_clock(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn evict(&mut self) {
        self.evict_to(self.budget);
    }
}

impl Default for TileStore {
    fn default() -> TileStore {
        TileStore::new(DEFAULT_TILE_BUDGET)
    }
}

impl crate::governor::Cache for TileStore {
    fn size(&self) -> usize {
        self.bytes
    }
    fn hit_rate(&self) -> u32 {
        self.hits.get().saturating_mul(1000) / self.lookups.get().max(1)
    }
    /// A tile is a full software rasterization; only decoded images and network fetches are costlier.
    fn rebuild_cost(&self) -> u32 {
        10
    }
    fn shrink_to(&mut self, bytes: usize) {
        self.evict_to(bytes);
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn mix(hash: u64, value: u64) -> u64 {
    hash_bytes(hash, &value.to_le_bytes())
}

fn mix_text(hash: u64, text: &str) -> u64 {
    hash_bytes(mix(hash, text.len() as u64), text.as_bytes())
}

fn transform_code(transform: Transform) -> u64 {
    match transform {
        Transform::None => 0,
        Transform::Upper => 1,
        Transform::Lower => 2,
        Transform::Capitalize => 3,
    }
}

fn mix_i(hash: u64, value: i32) -> u64 {
    mix(hash, value as i64 as u64)
}

fn mix_len(hash: u64, length: &crate::values::Length) -> u64 {
    match *length {
        crate::values::Length::Percent(p) => mix(mix(hash, 1), u64::from(p.to_bits())),
        crate::values::Length::Px(p) => mix(mix(hash, 2), u64::from(p.to_bits())),
        _ => mix(hash, 0),
    }
}

fn hash_item(item: &Item, dom: &Dom, generated: &[String]) -> u64 {
    let mut hash = FNV_OFFSET;
    match item {
        Item::Rect { x, y, w, h, color } => {
            hash = mix(hash, 0);
            for v in [*x, *y, *w, *h] {
                hash = mix_i(hash, v);
            }
            hash = mix(hash, u64::from(*color));
        }
        Item::Round { x, y, w, h, radius, color } => {
            hash = mix(hash, 10);
            for v in [*x, *y, *w, *h].into_iter().chain(radius.iter().copied()) {
                hash = mix_i(hash, v);
            }
            hash = mix(hash, u64::from(*color));
        }
        Item::Ring { x, y, w, h, radius, width, color } => {
            hash = mix(hash, 11);
            for v in [*x, *y, *w, *h].into_iter().chain(radius.iter().copied()).chain(width.iter().copied()) {
                hash = mix_i(hash, v);
            }
            for c in color {
                hash = mix(hash, u64::from(*c));
            }
        }
        Item::Text { x, y, w, text, size, color, bold, italic, mono, underline, strike, transform, preformatted, spacing } => {
            hash = mix(hash, 1);
            for v in [*x, *y, *w, *size, *spacing] {
                hash = mix_i(hash, v);
            }
            hash = mix(hash, u64::from(*color));
            for flag in [*bold, *italic, *mono, *underline, *strike, *preformatted] {
                hash = mix(hash, u64::from(flag));
            }
            hash = mix(hash, transform_code(*transform));
            hash = mix_text(hash, text.resolve(dom, generated));
            if let TextRef::Dom { node, start, end } = *text {
                hash = mix(mix(mix(hash, node as u64), u64::from(start)), u64::from(end));
            }
        }
        Item::Image { x, y, w, h, src, alt, fit, alpha, radius } => {
            hash = mix(hash, 2);
            for v in [*x, *y, *w, *h, *radius, *fit as i32, i32::from(*alpha)] {
                hash = mix_i(hash, v);
            }
            hash = mix_text(hash, src);
            hash = mix_text(hash, alt);
        }
        Item::Gradient { x, y, w, h, radius, gradient, alpha } => {
            hash = mix(hash, 12);
            for v in [*x, *y, *w, *h, i32::from(*alpha)].into_iter().chain(radius.iter().copied()) {
                hash = mix_i(hash, v);
            }
            match gradient.kind {
                crate::values::GradientKind::Linear(a) => hash = mix(mix(hash, 1), u64::from(a.to_bits())),
                crate::values::GradientKind::Radial => hash = mix(hash, 2),
            }
            for (color, pos) in &gradient.stops {
                hash = mix_len(mix(hash, u64::from(*color)), pos);
            }
        }
        Item::BgImage { x, y, w, h, src, ox, oy, tw, th, repeat_x, repeat_y, alpha, radius } => {
            hash = mix(hash, 13);
            for v in [*x, *y, *w, *h, *ox, *oy, *tw, *th, i32::from(*alpha), i32::from(*repeat_x), i32::from(*repeat_y)].into_iter().chain(radius.iter().copied()) {
                hash = mix_i(hash, v);
            }
            hash = mix_text(hash, src);
        }
        Item::Shadow { x, y, w, h, radius, blur, color, inset } => {
            hash = mix(hash, 14);
            for v in [*x, *y, *w, *h, *radius, *blur, i32::from(*inset)] {
                hash = mix_i(hash, v);
            }
            hash = mix(hash, u64::from(*color));
        }
        Item::ClipPush { x, y, w, h, radius } => {
            hash = mix(hash, 15);
            for v in [*x, *y, *w, *h].into_iter().chain(radius.iter().copied()) {
                hash = mix_i(hash, v);
            }
        }
        Item::ClipPop => hash = mix(hash, 16),
    }
    hash
}

/// Computes one content hash per tile from the finished display list. This is the only full pass
/// over the items; paint never hashes a display item. A clip pop hashes into the same tiles as the
/// push it closes, so changing a clip changes every tile it covered.
pub fn hash_layout(items: &[Item], dom: &Dom, generated: &[String], width: i32, height: i32, background: u32) -> Vec<u64> {
    let cols = (width.max(0) + TILE_SIZE - 1) / TILE_SIZE;
    let rows = (height.max(0) + TILE_SIZE - 1) / TILE_SIZE;
    if cols == 0 || rows == 0 {
        return Vec::new();
    }
    let mut hashes = Vec::with_capacity((cols * rows) as usize);
    for ty in 0..rows {
        for tx in 0..cols {
            let tw = (width - tx * TILE_SIZE).clamp(0, TILE_SIZE);
            let th = (height - ty * TILE_SIZE).clamp(0, TILE_SIZE);
            let mut seed = mix(FNV_OFFSET, u64::from(background));
            seed = mix(seed, tx as i64 as u64);
            seed = mix(seed, ty as i64 as u64);
            seed = mix(seed, tw as u64);
            hashes.push(mix(seed, th as u64));
        }
    }
    let mut clips: Vec<(i32, i32, i32, i32)> = Vec::new();
    for item in items {
        let item_hash = hash_item(item, dom, generated);
        let (x0, y0, x1, y1) = match item {
            Item::ClipPush { .. } => {
                let b = item.bounds();
                clips.push(b);
                b
            }
            Item::ClipPop => clips.pop().unwrap_or((0, 0, 0, 0)),
            other => other.bounds(),
        };
        let x0 = x0.clamp(0, width);
        let y0 = y0.clamp(0, height);
        let x1 = x1.clamp(0, width);
        let y1 = y1.clamp(0, height);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let tx0 = x0 / TILE_SIZE;
        let tx1 = (x1 - 1) / TILE_SIZE;
        let ty0 = y0 / TILE_SIZE;
        let ty1 = (y1 - 1) / TILE_SIZE;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let index = (ty * cols + tx) as usize;
                if let Some(hash) = hashes.get_mut(index) {
                    *hash = mix(*hash, item_hash);
                }
            }
        }
    }
    hashes
}
