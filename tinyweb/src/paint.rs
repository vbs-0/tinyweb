//! A software rasteriser for the display list: rectangles, rounded shapes, gradients, shadows,
//! images, bitmap and TrueType text, with a clip stack, on a canvas of `0x00RRGGBB` pixels.

use crate::dom::Dom;
use crate::layout::{cell_width, Item, Layout};
use crate::style::{ObjectFit, Transform};
use crate::text::for_each_display_char;
use crate::tile::{Tile, TileId, TileStore, TILE_SIZE};
use crate::values::{Gradient, GradientKind, Length};
use crate::Resources;
use alloc::rc::Rc;
use alloc::vec::Vec;
use font8x8::legacy::BASIC_LEGACY;

pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Clip {
    fn intersect(&self, o: &Clip) -> Clip {
        Clip { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

/// `color` (with its own alpha) over `dst` at `cov`/255 coverage.
fn blend_px(dst: u32, color: u32, cov: u32) -> u32 {
    let alpha = (color >> 24) * cov / 255;
    if alpha >= 255 {
        return color & 0x00ff_ffff;
    }
    if alpha == 0 {
        return dst;
    }
    let mix = |shift: u32| {
        let (new, old) = ((color >> shift) & 0xff, (dst >> shift) & 0xff);
        ((new * alpha + old * (255 - alpha) + 127) / 255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

impl Canvas<'_> {
    pub fn fill(&mut self, color: u32) {
        self.pixels.fill(color & 0x00ff_ffff);
    }

    fn whole(&self) -> Clip {
        Clip { x0: 0, y0: 0, x1: self.width as i32, y1: (self.pixels.len() / self.width.max(1)) as i32 }
    }

    /// Fills a rectangle, clipped to the canvas. `color` is `0xAARRGGBB`.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let clip = self.whole();
        self.rect(&clip, x, y, w, h, color);
    }

    /// Draws a line of text with the built-in font and returns its width in pixels.
    pub fn draw_text(&mut self, x: i32, y: i32, string: &str, size: i32, color: u32) -> i32 {
        let clip = self.whole();
        text(self, &clip, x, y, string, size, color, false, false, false, false, Transform::None, false, 0);
        string.chars().count() as i32 * cell_width(size)
    }

    fn put(&mut self, clip: &Clip, x: i32, y: i32, color: u32) {
        if x < clip.x0 || y < clip.y0 || x >= clip.x1 || y >= clip.y1 {
            return;
        }
        let at = y as usize * self.width + x as usize;
        self.pixels[at] = blend_px(self.pixels[at], color, 255);
    }

    fn rect(&mut self, clip: &Clip, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let alpha = color >> 24;
        if alpha == 0 {
            return;
        }
        let (x0, y0, x1, y1) = (x.max(clip.x0), y.max(clip.y0), (x + w).min(clip.x1), (y + h).min(clip.y1));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for row in y0..y1 {
            let base = row as usize * self.width;
            let span = &mut self.pixels[base + x0 as usize..base + x1 as usize];
            if alpha == 255 {
                span.fill(color & 0x00ff_ffff);
            } else {
                for px in span {
                    *px = blend_px(*px, color, 255);
                }
            }
        }
    }
}

/// Maps a character to one the built-in ASCII font has.
fn fold(c: char) -> char {
    match c {
        ' '..='~' => c,
        '\u{a0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' => ' ',
        '\u{2018}' | '\u{2019}' | '\u{b4}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
        '\u{2026}' => '.',
        '\u{2022}' | '\u{b7}' | '\u{25cf}' | '\u{25aa}' | '\u{25e6}' => '*',
        '\u{ab}' | '\u{2039}' => '<',
        '\u{bb}' | '\u{203a}' => '>',
        '\u{d7}' => 'x',
        '\u{a9}' => 'c',
        '\u{e0}'..='\u{e5}' => 'a',
        '\u{e8}'..='\u{eb}' => 'e',
        '\u{ec}'..='\u{ef}' => 'i',
        '\u{f2}'..='\u{f6}' => 'o',
        '\u{f9}'..='\u{fc}' => 'u',
        '\u{e7}' => 'c',
        '\u{f1}' => 'n',
        '\u{c0}'..='\u{c5}' => 'A',
        '\u{c8}'..='\u{cb}' => 'E',
        '\u{d6}' => 'O',
        '\u{dc}' => 'U',
        _ => '?',
    }
}

#[allow(clippy::too_many_arguments)]
fn text(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, source: &str, size: i32, color: u32, bold: bool, italic: bool, underline: bool, strike: bool, transform: Transform, preformatted: bool, spacing: i32) {
    let cw = cell_width(size);
    let mut cell_x = x;
    for_each_display_char(source, transform, preformatted, |c| {
        let glyph = &BASIC_LEGACY[fold(c) as usize & 0x7f];
        if cell_x + cw + size / 4 >= clip.x0 && cell_x < clip.x1 {
            for row in 0..size {
                let bits = glyph[(row * 8 / size) as usize];
                if bits == 0 {
                    continue;
                }
                let shift = if italic { (size - 1 - row) / 4 } else { 0 };
                for col in 0..cw {
                    if bits >> (col * 8 / cw) & 1 != 0 {
                        canvas.put(clip, cell_x + col + shift, y + row, color);
                        if bold {
                            canvas.put(clip, cell_x + col + shift + 1, y + row, color);
                        }
                    }
                }
            }
        }
        cell_x += cw + spacing;
    });
    let width = cell_x - x;
    let thickness = (size / 14).max(1);
    if underline {
        canvas.rect(clip, x, y + size - thickness - 1, width, thickness, color);
    }
    if strike {
        canvas.rect(clip, x, y + size / 2, width, thickness, color);
    }
}

/// Coverage (0..=1) of the pixel centred at `(fx, fy)` by the rounded rectangle.
fn round_cov(fx: f32, fy: f32, x: i32, y: i32, w: i32, h: i32, r: &[i32; 4]) -> f32 {
    let (lx, ly) = (fx - x as f32, fy - y as f32);
    let (w, h) = (w as f32, h as f32);
    let (r0, r1, r2, r3) = (r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32);
    let (rad, cx, cy) = if lx < r0 && ly < r0 {
        (r0, r0, r0)
    } else if lx > w - r1 && ly < r1 {
        (r1, w - r1, r1)
    } else if lx > w - r2 && ly > h - r2 {
        (r2, w - r2, h - r2)
    } else if lx < r3 && ly > h - r3 {
        (r3, r3, h - r3)
    } else {
        return 1.0;
    };
    let d = libm_sqrt((lx - cx) * (lx - cx) + (ly - cy) * (ly - cy));
    (rad - d + 0.5).clamp(0.0, 1.0)
}

/// Square root without `std`: Newton iterations are plenty for pixel coverage.
fn libm_sqrt(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut x = if v > 1.0 { v / 2.0 } else { 1.0 };
    for _ in 0..8 {
        x = 0.5 * (x + v / x);
    }
    x
}

fn has_radius(r: &[i32; 4]) -> bool {
    r.iter().any(|&v| v > 0)
}

#[allow(clippy::too_many_arguments)]
fn fill_round(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, radius: &[i32; 4], color: u32) {
    if !has_radius(radius) {
        return canvas.rect(clip, x, y, w, h, color);
    }
    let rmax = radius.iter().copied().max().unwrap_or(0);
    let (x0, y0, x1, y1) = (x.max(clip.x0), y.max(clip.y0), (x + w).min(clip.x1), (y + h).min(clip.y1));
    for row in y0..y1 {
        let near_edge = row - y < rmax || (y + h) - row <= rmax;
        for col in x0..x1 {
            let corner = near_edge && (col - x < rmax || (x + w) - col <= rmax);
            let cov = if corner { (round_cov(col as f32 + 0.5, row as f32 + 0.5, x, y, w, h, radius) * 255.0) as u32 } else { 255 };
            if cov > 0 {
                let at = row as usize * canvas.width + col as usize;
                canvas.pixels[at] = blend_px(canvas.pixels[at], color, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ring(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, radius: &[i32; 4], width: &[i32; 4], color: &[u32; 4]) {
    let inner = [x + width[3], y + width[0], w - width[1] - width[3], h - width[0] - width[2]];
    let inner_r = [
        (radius[0] - width[0].max(width[3])).max(0),
        (radius[1] - width[0].max(width[1])).max(0),
        (radius[2] - width[2].max(width[1])).max(0),
        (radius[3] - width[2].max(width[3])).max(0),
    ];
    let (x0, y0, x1, y1) = (x.max(clip.x0), y.max(clip.y0), (x + w).min(clip.x1), (y + h).min(clip.y1));
    for row in y0..y1 {
        for col in x0..x1 {
            let (fx, fy) = (col as f32 + 0.5, row as f32 + 0.5);
            let outer = round_cov(fx, fy, x, y, w, h, radius);
            if outer <= 0.0 {
                continue;
            }
            let inside = if inner[2] > 0 && inner[3] > 0 { round_cov(fx, fy, inner[0], inner[1], inner[2], inner[3], &inner_r) * if col >= inner[0] && col < inner[0] + inner[2] && row >= inner[1] && row < inner[1] + inner[3] { 1.0 } else { 0.0 } } else { 0.0 };
            let cov = ((outer - inside).clamp(0.0, 1.0) * 255.0) as u32;
            if cov == 0 {
                continue;
            }
            let (dl, dr, dt, db) = (col - x, x + w - 1 - col, row - y, y + h - 1 - row);
            let side = if dt <= dl.min(dr).min(db) { 0 } else if db <= dl.min(dr) { 2 } else if dl <= dr { 3 } else { 1 };
            let at = row as usize * canvas.width + col as usize;
            canvas.pixels[at] = blend_px(canvas.pixels[at], color[side], cov);
        }
    }
}

fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let (p, q) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        (p + (q - p) * t + 0.5) as u32
    };
    ch(24) << 24 | ch(16) << 16 | ch(8) << 8 | ch(0)
}

fn sin_cos(deg: f32) -> (f32, f32) {
    let r = deg * core::f32::consts::PI / 180.0;
    let r = r - (r / (2.0 * core::f32::consts::PI)).floor() * 2.0 * core::f32::consts::PI;
    let sin = |x: f32| {
        let x = if x > core::f32::consts::PI { x - 2.0 * core::f32::consts::PI } else { x };
        let (x, sign) = if x > core::f32::consts::FRAC_PI_2 { (core::f32::consts::PI - x, 1.0) } else if x < -core::f32::consts::FRAC_PI_2 { (-core::f32::consts::PI - x, 1.0) } else { (x, 1.0) };
        let x2 = x * x;
        sign * x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))))
    };
    (sin(r), sin(r + core::f32::consts::FRAC_PI_2))
}

#[allow(clippy::too_many_arguments)]
fn gradient(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, radius: &[i32; 4], g: &Gradient, alpha: u8) {
    let (sin, cos) = match g.kind {
        GradientKind::Linear(a) => sin_cos(a),
        GradientKind::Radial => (0.0, 1.0),
    };
    let (fw, fh) = (w as f32, h as f32);
    let length = match g.kind {
        GradientKind::Linear(_) => ((fw * sin).abs() + (fh * cos).abs()).max(1.0),
        GradientKind::Radial => libm_sqrt(fw * fw + fh * fh) / 2.0,
    };
    // Stop positions in 0..1.
    let n = g.stops.len();
    let mut pos: Vec<f32> = alloc::vec![-1.0; n];
    for (i, (_, p)) in g.stops.iter().enumerate() {
        pos[i] = match *p {
            Length::Percent(v) => v / 100.0,
            Length::Px(v) => v / length,
            _ => -1.0,
        };
    }
    if pos[0] < 0.0 {
        pos[0] = 0.0;
    }
    if pos[n - 1] < 0.0 {
        pos[n - 1] = 1.0;
    }
    let mut i = 0;
    while i < n {
        if pos[i] < 0.0 {
            let start = i - 1;
            let mut end = i;
            while pos[end] < 0.0 {
                end += 1;
            }
            for k in start + 1..end {
                pos[k] = pos[start] + (pos[end] - pos[start]) * (k - start) as f32 / (end - start) as f32;
            }
            i = end;
        }
        i += 1;
    }
    for k in 1..n {
        pos[k] = pos[k].max(pos[k - 1]);
    }
    let (cx, cy) = (x as f32 + fw / 2.0, y as f32 + fh / 2.0);
    let (x0, y0, x1, y1) = (x.max(clip.x0), y.max(clip.y0), (x + w).min(clip.x1), (y + h).min(clip.y1));
    for row in y0..y1 {
        for col in x0..x1 {
            let (fx, fy) = (col as f32 + 0.5, row as f32 + 0.5);
            let t = match g.kind {
                GradientKind::Linear(_) => ((fx - cx) * sin - (fy - cy) * cos) / length + 0.5,
                GradientKind::Radial => {
                    let (dx, dy) = ((fx - cx) / (fw / 2.0).max(1.0), (fy - cy) / (fh / 2.0).max(1.0));
                    libm_sqrt(dx * dx + dy * dy) / core::f32::consts::SQRT_2
                }
            };
            let mut k = 0;
            while k + 1 < n && t > pos[k + 1] {
                k += 1;
            }
            let color = if t <= pos[0] {
                g.stops[0].0
            } else if k + 1 >= n {
                g.stops[n - 1].0
            } else {
                let span = (pos[k + 1] - pos[k]).max(0.0001);
                lerp_color(g.stops[k].0, g.stops[k + 1].0, ((t - pos[k]) / span).clamp(0.0, 1.0))
            };
            let cov = if has_radius(radius) { (round_cov(fx, fy, x, y, w, h, radius) * 255.0) as u32 } else { 255 };
            let at = row as usize * canvas.width + col as usize;
            canvas.pixels[at] = blend_px(canvas.pixels[at], color, cov * u32::from(alpha) / 255);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn shadow(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, radius: i32, blur: i32, color: u32, inset: bool) {
    let b = blur.max(0) as f32;
    let r = [radius.clamp(0, w.min(h).max(0) / 2); 4];
    let (grow, area) = if inset { (0, (x, y, w, h)) } else { (blur, (x - blur, y - blur, w + 2 * blur, h + 2 * blur)) };
    let _ = grow;
    let (x0, y0, x1, y1) = (area.0.max(clip.x0), area.1.max(clip.y0), (area.0 + area.2).min(clip.x1), (area.1 + area.3).min(clip.y1));
    for row in y0..y1 {
        for col in x0..x1 {
            let (fx, fy) = (col as f32 + 0.5, row as f32 + 0.5);
            // Signed distance to the rectangle (negative inside), ignoring the corner arcs beyond the radius test.
            let dx = (x as f32 - fx).max(fx - (x + w) as f32);
            let dy = (y as f32 - fy).max(fy - (y + h) as f32);
            let mut d = if dx > 0.0 && dy > 0.0 { libm_sqrt(dx * dx + dy * dy) } else { dx.max(dy) };
            if r[0] > 0 {
                let cov = round_cov(fx, fy, x, y, w, h, &r);
                if cov < 1.0 && d <= 0.0 {
                    d = 0.5 - cov;
                }
            }
            let cov = if inset { (0.5 + d / b.max(1.0)).clamp(0.0, 1.0) * if d <= 0.0 { 1.0 } else { 0.0 } } else if b > 0.0 { (0.5 - d / (2.0 * b)).clamp(0.0, 1.0) } else if d <= 0.0 { 1.0 } else { 0.0 };
            if cov > 0.0 {
                let at = row as usize * canvas.width + col as usize;
                canvas.pixels[at] = blend_px(canvas.pixels[at], color, (cov * 255.0) as u32);
            }
        }
    }
}

/// Averages a `n x n` block of source pixels around `(fx, fy)` (premultiplied by alpha).
fn sample(pixels: &[u32], iw: i32, ih: i32, fx: f32, fy: f32, step_x: f32, step_y: f32) -> u32 {
    let nx = (step_x as i32).clamp(1, 4);
    let ny = (step_y as i32).clamp(1, 4);
    if nx == 1 && ny == 1 {
        let (sx, sy) = ((fx as i32).clamp(0, iw - 1), (fy as i32).clamp(0, ih - 1));
        return pixels[(sy * iw + sx) as usize];
    }
    let (mut a, mut r, mut g, mut b) = (0u32, 0u32, 0u32, 0u32);
    for j in 0..ny {
        for i in 0..nx {
            let sx = ((fx + (i as f32 + 0.5) * step_x / nx as f32 - step_x / 2.0) as i32).clamp(0, iw - 1);
            let sy = ((fy + (j as f32 + 0.5) * step_y / ny as f32 - step_y / 2.0) as i32).clamp(0, ih - 1);
            let p = pixels[(sy * iw + sx) as usize];
            let pa = p >> 24;
            a += pa;
            r += ((p >> 16) & 0xff) * pa;
            g += ((p >> 8) & 0xff) * pa;
            b += (p & 0xff) * pa;
        }
    }
    let count = (nx * ny) as u32;
    if a == 0 {
        return 0;
    }
    ((a / count) << 24) | ((r / a) << 16) | ((g / a) << 8) | (b / a)
}

#[allow(clippy::too_many_arguments)]
fn image(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, iw: i32, ih: i32, pixels: &[u32], fit: ObjectFit, alpha: u8, radius: i32) {
    if w <= 0 || h <= 0 || iw <= 0 || ih <= 0 {
        return;
    }
    let (fw, fh, fiw, fih) = (w as f32, h as f32, iw as f32, ih as f32);
    let contain = (fw / fiw).min(fh / fih);
    let cover = (fw / fiw).max(fh / fih);
    // Destination rectangle and the source window that fills it.
    let (dx, dy, dw, dh, sx0, sy0, sw, sh) = match fit {
        ObjectFit::Fill => (0.0, 0.0, fw, fh, 0.0, 0.0, fiw, fih),
        ObjectFit::Contain | ObjectFit::ScaleDown if fit == ObjectFit::Contain || contain < 1.0 => {
            let (dw, dh) = (fiw * contain, fih * contain);
            ((fw - dw) / 2.0, (fh - dh) / 2.0, dw, dh, 0.0, 0.0, fiw, fih)
        }
        ObjectFit::Cover => {
            let (sw, sh) = (fw / cover, fh / cover);
            (0.0, 0.0, fw, fh, (fiw - sw) / 2.0, (fih - sh) / 2.0, sw, sh)
        }
        _ => {
            let (dw, dh) = (fiw.min(fw), fih.min(fh));
            ((fw - dw) / 2.0, (fh - dh) / 2.0, dw, dh, (fiw - dw) / 2.0, (fih - dh) / 2.0, dw, dh)
        }
    };
    let rad = [radius; 4];
    let (x0, y0, x1, y1) = ((x + dx as i32).max(clip.x0), (y + dy as i32).max(clip.y0), ((x as f32 + dx + dw) as i32).min(clip.x1), ((y as f32 + dy + dh) as i32).min(clip.y1));
    let (kx, ky) = (sw / dw.max(1.0), sh / dh.max(1.0));
    for row in y0..y1 {
        let fy = sy0 + ((row - y) as f32 - dy + 0.5) * ky;
        for col in x0..x1 {
            let fx = sx0 + ((col - x) as f32 - dx + 0.5) * kx;
            let p = sample(pixels, iw, ih, fx, fy, kx, ky);
            let cov = if radius > 0 { (round_cov(col as f32 + 0.5, row as f32 + 0.5, x, y, w, h, &rad) * 255.0) as u32 } else { 255 };
            let at = row as usize * canvas.width + col as usize;
            canvas.pixels[at] = blend_px(canvas.pixels[at], p, cov * u32::from(alpha) / 255);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn bg_image(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, w: i32, h: i32, iw: i32, ih: i32, pixels: &[u32], ox: i32, oy: i32, tw: i32, th: i32, rx: bool, ry: bool, alpha: u8, radius: &[i32; 4]) {
    if tw <= 0 || th <= 0 || iw <= 0 || ih <= 0 {
        return;
    }
    let (x0, y0, x1, y1) = (x.max(clip.x0), y.max(clip.y0), (x + w).min(clip.x1), (y + h).min(clip.y1));
    let (kx, ky) = (iw as f32 / tw as f32, ih as f32 / th as f32);
    for row in y0..y1 {
        let ly = row - oy;
        if !ry && (ly < 0 || ly >= th) {
            continue;
        }
        let ly = ly.rem_euclid(th);
        for col in x0..x1 {
            let lx = col - ox;
            if !rx && (lx < 0 || lx >= tw) {
                continue;
            }
            let lx = lx.rem_euclid(tw);
            let p = sample(pixels, iw, ih, (lx as f32 + 0.5) * kx, (ly as f32 + 0.5) * ky, kx, ky);
            let cov = if has_radius(radius) { (round_cov(col as f32 + 0.5, row as f32 + 0.5, x, y, w, h, radius) * 255.0) as u32 } else { 255 };
            let at = row as usize * canvas.width + col as usize;
            canvas.pixels[at] = blend_px(canvas.pixels[at], p, cov * u32::from(alpha) / 255);
        }
    }
}

/// Paints `items` with `(ox, shift)` as the offset of page coordinates on the canvas.
#[allow(clippy::too_many_arguments)]
fn paint_items(items: &[Item], generated: &[alloc::string::String], dom: &Dom, canvas: &mut Canvas, ox: i32, shift: i32, base: &Clip, res: &dyn Resources, fonts: &crate::text::FontBook) {
    let mut clips: Vec<(Clip, [i32; 4])> = Vec::new();
    for item in items {
        let clip = clips.last().map(|c| c.0).unwrap_or(*base);
        match item {
            Item::ClipPush { x, y, w, h, radius } => {
                let r = Clip { x0: ox + x, y0: y + shift, x1: ox + x + w, y1: y + shift + h };
                clips.push((clip.intersect(&r), *radius));
                continue;
            }
            Item::ClipPop => {
                clips.pop();
                continue;
            }
            _ => {}
        }
        if clip.is_empty() {
            continue;
        }
        let (bx0, by0, bx1, by1) = item.bounds();
        if ox + bx1 < clip.x0 || ox + bx0 >= clip.x1 || by1 + shift < clip.y0 || by0 + shift >= clip.y1 {
            continue;
        }
        let top_radius = clips.last().map(|c| c.1).filter(has_radius);
        match item {
            Item::Rect { x, y, w, h, color } => canvas.rect(&clip, ox + x, y + shift, *w, *h, *color),
            Item::Round { x, y, w, h, radius, color } => fill_round(canvas, &clip, ox + x, y + shift, *w, *h, radius, *color),
            Item::Ring { x, y, w, h, radius, width, color } => ring(canvas, &clip, ox + x, y + shift, *w, *h, radius, width, color),
            Item::Text { x, y, text: text_ref, size, color, bold, italic, mono, underline, strike, transform, preformatted, spacing, .. } => {
                let source = text_ref.resolve(dom, generated);
                if fonts.has_fonts() {
                    text_tt(canvas, &clip, ox + x, y + shift, source, *size, *color, *bold, *italic, *mono, *underline, *strike, *transform, *preformatted, *spacing, fonts);
                } else {
                    text(canvas, &clip, ox + x, y + shift, source, *size, *color, *bold, *italic, *underline, *strike, *transform, *preformatted, *spacing);
                }
            }
            Item::Image { x, y, w, h, src, alt, fit, alpha, radius } => {
                let (left, top) = (ox + x, y + shift);
                if let Some((iw, ih, pixels)) = res.image(src) {
                    let radius = if *radius == 0 { top_radius.map_or(0, |r| r[0]) } else { *radius };
                    image(canvas, &clip, left, top, *w, *h, iw, ih, pixels, *fit, *alpha, radius);
                } else if !src.is_empty() || !alt.is_empty() {
                    canvas.rect(&clip, left, top, *w, *h, 0xffec_ecec);
                    for (rx, ry, rw, rh) in [(left, top, *w, 1), (left, top + h - 1, *w, 1), (left, top, 1, *h), (left + w - 1, top, 1, *h)] {
                        canvas.rect(&clip, rx, ry, rw, rh, 0xffb4_b4b4);
                    }
                    if !alt.is_empty() && *h >= 12 {
                        text(canvas, &clip, left + 3, top + 3, alt, 12.min(*h - 6).max(8), 0xff70_7070, false, false, false, false, Transform::None, false, 0);
                    }
                }
            }
            Item::Gradient { x, y, w, h, radius, gradient: g, alpha } => {
                let radius = if !has_radius(radius) { top_radius.unwrap_or(*radius) } else { *radius };
                self::gradient(canvas, &clip, ox + x, y + shift, *w, *h, &radius, g, *alpha)
            }
            Item::BgImage { x, y, w, h, src, ox: bx, oy: by, tw, th, repeat_x, repeat_y, alpha, radius } => {
                if let Some((iw, ih, pixels)) = res.image(src) {
                    let radius = if !has_radius(radius) { top_radius.unwrap_or(*radius) } else { *radius };
                    bg_image(canvas, &clip, ox + x, y + shift, *w, *h, iw, ih, pixels, ox + bx, by + shift, *tw, *th, *repeat_x, *repeat_y, *alpha, &radius);
                }
            }
            Item::Shadow { x, y, w, h, radius, blur, color, inset } => shadow(canvas, &clip, ox + x, y + shift, *w, *h, *radius, *blur, *color, *inset),
            Item::ClipPush { .. } | Item::ClipPop => {}
        }
    }
}

/// The page background as an opaque colour: a transparent page shows the white of the canvas.
fn canvas_color(layout: &Layout) -> u32 {
    if layout.background >> 24 == 0 { 0xffff_ffff } else { layout.background | 0xff00_0000 }
}

/// Paints the page into the rectangle `(ox, oy, w, h)` of the canvas, `scroll` pixels down the document.
#[allow(clippy::too_many_arguments)]
pub fn paint(layout: &Layout, dom: &Dom, canvas: &mut Canvas, ox: i32, oy: i32, w: i32, h: i32, scroll: i32, res: &dyn Resources, fonts: &crate::text::FontBook) {
    let clip = Clip { x0: ox.max(0), y0: oy.max(0), x1: (ox + w).min(canvas.width as i32), y1: (oy + h).min(canvas.height as i32) };
    paint_clipped(layout, dom, canvas, ox, oy, scroll, res, fonts, &clip);
    paint_fixed(layout, dom, canvas, ox, oy, res, fonts, &clip);
}

#[allow(clippy::too_many_arguments)]
fn paint_clipped(layout: &Layout, dom: &Dom, canvas: &mut Canvas, ox: i32, oy: i32, scroll: i32, res: &dyn Resources, fonts: &crate::text::FontBook, clip: &Clip) {
    canvas.rect(clip, clip.x0, clip.y0, clip.x1 - clip.x0, clip.y1 - clip.y0, canvas_color(layout));
    paint_items(&layout.items, &layout.generated_text, dom, canvas, ox, oy - scroll, clip, res, fonts);
}

/// Content that does not scroll (`position: fixed`), drawn over the page at the viewport origin.
#[allow(clippy::too_many_arguments)]
fn paint_fixed(layout: &Layout, dom: &Dom, canvas: &mut Canvas, ox: i32, oy: i32, res: &dyn Resources, fonts: &crate::text::FontBook, clip: &Clip) {
    if !layout.fixed.is_empty() {
        paint_items(&layout.fixed, &layout.generated_text, dom, canvas, ox, oy, clip, res, fonts);
    }
}

/// Paints through the content-hashed tile cache. The target rectangle is filled with the page
/// background first, then each visible tile is either rasterized on demand or blitted from cache.
#[allow(clippy::too_many_arguments)]
pub fn paint_tiled(layout: &Layout, dom: &Dom, canvas: &mut Canvas, ox: i32, oy: i32, w: i32, h: i32, scroll: i32, res: &dyn Resources, fonts: &crate::text::FontBook, tiles: &mut TileStore) {
    let clip = Clip { x0: ox.max(0), y0: oy.max(0), x1: (ox + w).min(canvas.width as i32), y1: (oy + h).min(canvas.height as i32) };
    if clip.x1 <= clip.x0 || clip.y1 <= clip.y0 {
        return;
    }
    canvas.rect(&clip, ox, oy, w, h, canvas_color(layout));
    let page_x0 = (clip.x0 - ox).max(0).min(layout.width);
    let page_x1 = (clip.x1 - ox).max(0).min(layout.width);
    let page_y0 = (scroll + (clip.y0 - oy).max(0)).max(0).min(layout.height);
    let page_y1 = (scroll + (clip.y1 - oy).max(0)).max(0).min(layout.height);
    if page_x1 > page_x0 && page_y1 > page_y0 {
        let (tx0, tx1) = (page_x0 / TILE_SIZE, (page_x1 - 1) / TILE_SIZE);
        let (ty0, ty1) = (page_y0 / TILE_SIZE, (page_y1 - 1) / TILE_SIZE);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let id = TileId::new(tx, ty);
                let hash = layout.tile_hash(id).unwrap_or(0);
                if tiles.get(id, hash).is_none() {
                    let tile_x = tx * TILE_SIZE;
                    let tile_y = ty * TILE_SIZE;
                    let tw = (layout.width - tile_x).clamp(0, TILE_SIZE);
                    let th = (layout.height - tile_y).clamp(0, TILE_SIZE);
                    if tw <= 0 || th <= 0 {
                        continue;
                    }
                    let mut pixels = alloc::vec![0x00ff_ffffu32; (tw * th) as usize];
                    {
                        let mut tile_canvas = Canvas { pixels: &mut pixels, width: tw as usize, height: th as usize };
                        let tile_clip = Clip { x0: 0, y0: 0, x1: tw, y1: th };
                        paint_clipped(layout, dom, &mut tile_canvas, -tile_x, 0, tile_y, res, fonts, &tile_clip);
                    }
                    tiles.insert(id, hash, tw, th, Rc::from(pixels));
                }
                if let Some(tile) = tiles.peek(id, hash) {
                    blit_tile(canvas, &clip, tile, ox + tx * TILE_SIZE, oy + ty * TILE_SIZE - scroll);
                }
            }
        }
    }
    paint_fixed(layout, dom, canvas, ox, oy, res, fonts, &clip);
}

fn blit_tile(canvas: &mut Canvas, clip: &Clip, tile: &Tile, dx: i32, dy: i32) {
    let Some(pixels) = tile.cpu_pixels() else { return };
    let sx0 = (clip.x0 - dx).max(0);
    let sy0 = (clip.y0 - dy).max(0);
    let sx1 = (clip.x1 - dx).min(tile.width);
    let sy1 = (clip.y1 - dy).min(tile.height);
    if sx1 <= sx0 || sy1 <= sy0 {
        return;
    }
    let len = (sx1 - sx0) as usize;
    for row in sy0..sy1 {
        let src = (row * tile.width + sx0) as usize;
        let dst = (dy + row) as usize * canvas.width + (dx + sx0) as usize;
        canvas.pixels[dst..dst + len].copy_from_slice(&pixels[src..src + len]);
    }
}

/// Text drawn with the installed TrueType fonts: per-glyph coverage bitmaps alpha-blended onto
/// the canvas. `y` is the top of the em box, matching how layout positions text.
#[allow(clippy::too_many_arguments)]
fn text_tt(canvas: &mut Canvas, clip: &Clip, x: i32, y: i32, source: &str, size: i32, color: u32, bold: bool, italic: bool, mono: bool, underline: bool, strike: bool, transform: Transform, preformatted: bool, spacing: i32, fonts: &crate::text::FontBook) {
    let face = crate::text::Face::pick(bold, mono);
    let Some((ascent, descent, _)) = fonts.vertical(size, face) else { return };
    let baseline = y + ascent;
    let em = ascent - descent;
    let mut pen = x;
    let alpha = color >> 24;
    for_each_display_char(source, transform, preformatted, |c| {
        if let Some((xmin, ymin, gw, gh, bitmap, advance)) = fonts.rasterize_glyph(c, size, face) {
            let top = baseline - ymin - gh as i32;
            let left = pen + xmin;
            if left + (gw as i32) >= clip.x0 && left < clip.x1 {
                for row in 0..gh as i32 {
                    let shear = if italic { (em / 2 - row) / 4 } else { 0 };
                    let py = top + row;
                    if py < clip.y0 || py >= clip.y1 {
                        continue;
                    }
                    for col in 0..gw as i32 {
                        let cov = bitmap[(row * gw as i32 + col) as usize] as u32;
                        if cov == 0 {
                            continue;
                        }
                        let px = left + col + shear;
                        if px < clip.x0 || px >= clip.x1 {
                            continue;
                        }
                        let idx = py as usize * canvas.width + px as usize;
                        canvas.pixels[idx] = blend_px(canvas.pixels[idx], 0xff00_0000 | (color & 0x00ff_ffff), cov * alpha / 255);
                    }
                }
            }
            pen += (advance + 0.5) as i32 + spacing;
        } else {
            pen += (size + 1) / 2 + spacing;
        }
    });
    let thickness = (size / 12).max(1);
    if underline {
        canvas.rect(clip, x, baseline + 1, pen - x, thickness, color);
    }
    if strike {
        canvas.rect(clip, x, y + em / 2, pen - x, thickness, color);
    }
}
