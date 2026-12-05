//! TrueType text: measuring, line metrics and rasterised glyphs with a cache.
//!
//! The engine works without any font (falling back to the built-in bitmap font, which is also
//! what happens on systems too small to care). A `FontBook` holds up to three typefaces —
//! regular, bold and monospace — handed to it as bytes by the embedder. Italic is synthesised
//! by shearing, small-caps and font families beyond monospace are out of scope for now.

use crate::style::Transform;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

/// Walks the characters paint will actually draw for a source string. Normal text maps a
/// non-breaking space to a space; preformatted text drops carriage returns and expands tabs to
/// four spaces. Case transforms are applied here too, so a display item can keep pointing at the
/// source range while paint reproduces the styled output without allocating a new string.
pub fn for_each_display_char(text: &str, transform: Transform, preformatted: bool, mut f: impl FnMut(char)) {
    let mut first = true;
    for c in text.chars() {
        let c = if preformatted {
            if c == '\r' {
                continue;
            }
            if c == '\t' {
                for _ in 0..4 {
                    f(' ');
                }
                first = false;
                continue;
            }
            c
        } else if c == '\u{a0}' {
            ' '
        } else {
            c
        };
        match transform {
            Transform::None => f(c),
            Transform::Upper => {
                for c in c.to_uppercase() {
                    f(c);
                }
            }
            Transform::Lower => {
                for c in c.to_lowercase() {
                    f(c);
                }
            }
            Transform::Capitalize => {
                if first {
                    for c in c.to_uppercase() {
                        f(c);
                    }
                } else {
                    f(c);
                }
            }
        }
        first = false;
    }
}

/// Which typeface a run of text uses.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Face {
    Regular,
    Bold,
    Mono,
    MonoBold,
}

impl Face {
    pub fn pick(bold: bool, mono: bool) -> Face {
        match (bold, mono) {
            (true, true) => Face::MonoBold,
            (true, false) => Face::Bold,
            (false, true) => Face::Mono,
            (false, false) => Face::Regular,
        }
    }
}

struct CachedGlyph {
    bitmap: Rc<[u8]>,
    xmin: i32,
    ymin: i32,
    width: usize,
    height: usize,
}

pub struct FontBook {
    regular: Option<fontdue::Font>,
    bold: Option<fontdue::Font>,
    mono: Option<fontdue::Font>,
    cache: RefCell<BTreeMap<(u32, u16, u8), CachedGlyph>>,
    hits: core::cell::Cell<u32>,
    lookups: core::cell::Cell<u32>,
}

impl Default for FontBook {
    fn default() -> FontBook {
        FontBook::new()
    }
}

/// The largest glyph cache before it is flushed. A page of text uses a few hundred distinct
/// glyphs; 4096 covers many pages at many sizes, at roughly a kilobyte a glyph.
const MAX_GLYPH_CACHE: usize = 4096;

impl FontBook {
    pub fn new() -> FontBook {
        FontBook { regular: None, bold: None, mono: None, cache: RefCell::new(BTreeMap::new()), hits: core::cell::Cell::new(0), lookups: core::cell::Cell::new(0) }
    }

    /// True once at least the regular face is installed.
    pub fn has_fonts(&self) -> bool {
        self.regular.is_some()
    }

    /// Installs a typeface from its bytes (`&'static` or owned; nothing is copied).
    /// Unknown or broken fonts are ignored, leaving the bitmap fallback in place.
    pub fn install(&mut self, bytes: impl core::ops::Deref<Target = [u8]> + 'static, face: Face) {
        let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok();
        if let Some(font) = font {
            self.cache.borrow_mut().clear();
            match face {
                Face::Regular => self.regular = Some(font),
                Face::Bold => self.bold = Some(font),
                Face::Mono | Face::MonoBold => self.mono = Some(font),
            }
        }
    }

    fn font(&self, face: Face) -> Option<&fontdue::Font> {
        match face {
            Face::Regular => self.regular.as_ref(),
            Face::Bold => self.bold.as_ref().or(self.regular.as_ref()),
            Face::Mono | Face::MonoBold => self.mono.as_ref().or(self.regular.as_ref()),
        }
    }

    /// The width of a run of text in whole pixels, or `None` without fonts (the caller then
    /// uses the bitmap font's fixed cell width).
    pub fn measure(&self, text: &str, size: i32, face: Face) -> Option<i32> {
        let font = self.font(face)?;
        let px = size as f32;
        let mut width = 0.0f32;
        for c in text.chars() {
            width += font.metrics(c, px).advance_width;
        }
        Some((width + 0.5) as i32)
    }

    /// Measures the same character stream paint will draw, including whitespace expansion and
    /// CSS case transforms, without building a transformed string.
    pub fn measure_display(&self, text: &str, size: i32, face: Face, transform: Transform, preformatted: bool) -> Option<i32> {
        let font = self.font(face)?;
        let px = size as f32;
        let mut width = 0.0f32;
        for_each_display_char(text, transform, preformatted, |c| width += font.metrics(c, px).advance_width);
        Some((width + 0.5) as i32)
    }

    /// The width of one space, for layout's inter-word gaps.
    pub fn space_width(&self, size: i32, face: Face) -> Option<i32> {
        self.measure(" ", size, face)
    }

    /// (ascent, descent, line height) in whole pixels at `size`. Ascent is positive, descent
    /// negative. Falls back to fractions of the size if the font has no line metrics.
    pub fn vertical(&self, size: i32, face: Face) -> Option<(i32, i32, i32)> {
        let font = self.font(face)?;
        let metrics = font.horizontal_line_metrics(size as f32);
        let (ascent, descent, gap) = match metrics {
            Some(m) => (m.ascent, m.descent, m.line_gap),
            None => (size as f32 * 0.8, -(size as f32) * 0.2, size as f32 * 0.2),
        };
        Some(((ascent + 0.5) as i32, (descent - 0.5) as i32, (ascent - descent + gap + 0.5) as i32))
    }

    /// The rasterised glyph for `(c, size, face)`, cached: `(xmin, ymin, width, height, bitmap,
    /// advance)`. The bitmap rows run top to bottom, one coverage byte per pixel, and belong at
    /// pen position `(x + xmin, baseline_y + ymin - height)` per fontdue's convention. The clone
    /// out of the cache is a reference-count bump, not a copy, so repainting is allocation-free.
    pub fn rasterize_glyph(&self, c: char, size: i32, face: Face) -> Option<(i32, i32, usize, usize, Rc<[u8]>, f32)> {
        let font = self.font(face)?;
        let key = (c as u32, size as u16, face as u8);
        {
            self.lookups.set(self.lookups.get() + 1);
            let cache = self.cache.borrow();
            if let Some(g) = cache.get(&key) {
                self.hits.set(self.hits.get() + 1);
                let advance = font.metrics(c, size as f32).advance_width;
                return Some((g.xmin, g.ymin, g.width, g.height, Rc::clone(&g.bitmap), advance));
            }
        }
        let (metrics, bitmap) = font.rasterize(c, size as f32);
        let advance = metrics.advance_width;
        let bitmap: Rc<[u8]> = Rc::from(bitmap);
        let result = (metrics.xmin, metrics.ymin, metrics.width, metrics.height, Rc::clone(&bitmap), advance);
        let mut cache = self.cache.borrow_mut();
        if cache.len() >= MAX_GLYPH_CACHE {
            cache.clear();
        }
        cache.insert(key, CachedGlyph { bitmap, xmin: metrics.xmin, ymin: metrics.ymin, width: metrics.width, height: metrics.height });
        Some(result)
    }
}


impl crate::governor::Cache for FontBook {
    /// Roughly a kilobyte a glyph entry on average, weighted by bitmap length.
    fn size(&self) -> usize {
        let cache = self.cache.borrow();
        cache.values().map(|g| g.bitmap.len() + 24).sum()
    }
    fn hit_rate(&self) -> u32 {
        let lookups = self.lookups.get();
        if lookups == 0 { 0 } else { self.hits.get() * 1000 / lookups }
    }
    /// Re-rasterizing a glyph is the cheapest rebuild in the engine.
    fn rebuild_cost(&self) -> u32 {
        1
    }
    /// The BTreeMap has no eviction order, so shrinking evicts every other entry — crude,
    /// but glyphs re-rasterize in microseconds and the cache refills within a frame.
    fn shrink_to(&mut self, bytes: usize) {
        let mut cache = self.cache.borrow_mut();
        while cache.len() > 4 && cache.values().map(|g| g.bitmap.len() + 24).sum::<usize>() > bytes {
            let keys: Vec<(u32, u16, u8)> = cache.keys().step_by(2).copied().collect();
            for key in keys {
                cache.remove(&key);
            }
            if cache.len() <= 4 {
                break;
            }
            if cache.values().map(|g| g.bitmap.len() + 24).sum::<usize>() <= bytes {
                break;
            }
            // If halving was not enough, clear; the refill cost is small.
            if cache.len() > 64 && cache.values().map(|g| g.bitmap.len() + 24).sum::<usize>() > bytes * 2 {
                cache.clear();
                break;
            }
        }
    }
}
