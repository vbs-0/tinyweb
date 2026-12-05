//! Image decoding into `0xAARRGGBB` pixels. PNG and GIF are decoded here, JPEG goes through
//! the zune-jpeg crate (writing a JPEG decoder is a project of its own; the proven one sits
//! behind this small interface and could be replaced). `data:` URLs are decoded too.
//!
//! Everything fails closed: a truncated or hostile file yields `None`, never a panic, and the
//! dimensions are capped so a page cannot allocate the whole machine with one image.

use alloc::vec::Vec;

/// Pixels of a decoded image, `0xAARRGGBB`, row by row, top row first.
pub struct Raster {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

/// The largest image accepted, per side and in total, so one file cannot exhaust memory.
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u32 = 24_000_000;

fn within_limits(width: u32, height: u32) -> bool {
    width >= 1 && height >= 1 && width <= MAX_SIDE && height <= MAX_SIDE && width.saturating_mul(height) <= MAX_PIXELS
}

/// Decodes an image, guessing the format from its first bytes. Returns `None` for anything
/// unrecognised or broken.
pub fn decode(bytes: &[u8]) -> Option<Raster> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        jpeg(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        gif(bytes)
    } else {
        None
    }
}

/// Decodes a `data:` URL (`data:image/png;base64,…`) into its bytes.
pub fn data_url(address: &str) -> Option<Vec<u8>> {
    let rest = address.strip_prefix("data:")?;
    let comma = rest.find(',')?;
    let (meta, data) = (&rest[..comma], &rest[comma + 1..]);
    if meta.ends_with(";base64") || meta.contains(";base64;") {
        base64(data)
    } else {
        // Plain percent-encoded data; only a small subset is worth supporting.
        let mut out = Vec::with_capacity(data.len());
        let bytes = data.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hi = hexval(bytes[i + 1])?;
                let lo = hexval(bytes[i + 2])?;
                out.push(hi << 4 | lo);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        Some(out)
    }
}

fn hexval(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn base64(data: &str) -> Option<Vec<u8>> {
    let table = |byte: u8| -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a' + 26) as u32),
            b'0'..=b'9' => Some((byte - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut bits = 0u32;
    let mut have = 0;
    for &byte in data.as_bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            break;
        }
        bits = bits << 6 | table(byte)?;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- PNG

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16le(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (a as i32, b as i32, c as i32);
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Unfilters `rows` scanlines of `row_bytes` (each prefixed by its filter type) into one buffer.
fn unfilter(data: &[u8], rows: usize, row_bytes: usize, bpp: usize) -> Option<Vec<u8>> {
    if rows == 0 || row_bytes == 0 {
        return Some(Vec::new());
    }
    let stride = row_bytes.checked_add(1)?;
    if data.len() < stride.checked_mul(rows)? {
        return None;
    }
    let mut out = alloc::vec![0u8; rows * row_bytes];
    for row in 0..rows {
        let filter = data[row * stride];
        let src = &data[row * stride + 1..row * stride + stride];
        let (done, rest) = out.split_at_mut(row * row_bytes);
        let cur = &mut rest[..row_bytes];
        match filter {
            0 => cur.copy_from_slice(src),
            1..=4 => {
                for i in 0..row_bytes {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    let b = if row > 0 { done[(row - 1) * row_bytes + i] } else { 0 };
                    let c = if row > 0 && i >= bpp { done[(row - 1) * row_bytes + i - bpp] } else { 0 };
                    let predictor = match filter {
                        1 => a,
                        2 => b,
                        3 => (((a as u16 + b as u16) / 2) & 0xff) as u8,
                        _ => paeth(a, b, c),
                    };
                    cur[i] = src[i].wrapping_add(predictor);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

struct PngInfo {
    width: u32,
    height: u32,
    depth: u8,
    kind: u8,
    interlace: u8,
}

/// Expands one unfiltered scanline into `0xAARRGGBB` pixels.
fn png_row(row: &[u8], pixels: usize, info: &PngInfo, palette: &[[u8; 3]], trns: &[u8], out: &mut [u32]) {
    let depth = info.depth as usize;
    let channels = match info.kind {
        0 | 3 => 1,
        4 => 2,
        2 => 3,
        _ => 4,
    };
    // Reads the `n`-th sample of the row at the image's bit depth.
    let sample = |n: usize| -> u32 {
        if depth == 16 {
            let at = n * 2;
            if at + 1 >= row.len() {
                return 0;
            }
            u32::from_be_bytes([0, 0, row[at], row[at + 1]])
        } else if depth == 8 {
            row.get(n).copied().unwrap_or(0) as u32
        } else {
            let bit = n * depth;
            let byte = row.get(bit / 8).copied().unwrap_or(0) as u32;
            (byte >> (8 - depth - bit % 8)) & ((1 << depth) - 1)
        }
    };
    let scale = |value: u32| -> u32 {
        match depth {
            16 => (value >> 8) & 0xff,
            8 => value & 0xff,
            _ => value * 255 / ((1 << depth) - 1),
        }
    };
    for x in 0..pixels.min(out.len()) {
        let base = x * channels;
        let (r, g, b, a) = match info.kind {
            0 => {
                let gray = sample(base);
                let clear = trns.len() >= 2 && gray == u32::from(u16::from_be_bytes([trns[0], trns[1]]));
                let v = scale(gray);
                (v, v, v, if clear { 0 } else { 255 })
            }
            2 => {
                let (cr, cg, cb) = (sample(base), sample(base + 1), sample(base + 2));
                let clear = trns.len() >= 6
                    && cr == u32::from(u16::from_be_bytes([trns[0], trns[1]]))
                    && cg == u32::from(u16::from_be_bytes([trns[2], trns[3]]))
                    && cb == u32::from(u16::from_be_bytes([trns[4], trns[5]]));
                (scale(cr), scale(cg), scale(cb), if clear { 0 } else { 255 })
            }
            3 => {
                let index = sample(base) as usize;
                let [r, g, b] = palette.get(index).copied().unwrap_or([0, 0, 0]);
                let alpha = if index < trns.len() { trns[index] as u32 } else { 255 };
                (r as u32, g as u32, b as u32, alpha)
            }
            4 => {
                let v = scale(sample(base));
                (v, v, v, scale(sample(base + 1)))
            }
            _ => (scale(sample(base)), scale(sample(base + 1)), scale(sample(base + 2)), scale(sample(base + 3))),
        };
        out[x] = a << 24 | r << 16 | g << 8 | b;
    }
}

fn png(bytes: &[u8]) -> Option<Raster> {
    let mut reader = Reader { bytes: &bytes[8..], at: 0 };
    let mut info: Option<PngInfo> = None;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    loop {
        let length = reader.u32()? as usize;
        let kind = reader.take(4)?;
        let data = reader.take(length)?;
        reader.take(4)?; // crc, unchecked: a corrupt image just looks corrupt
        match kind {
            b"IHDR" => {
                let mut head = Reader { bytes: data, at: 0 };
                let (width, height) = (head.u32()?, head.u32()?);
                let (depth, kind) = (head.u8()?, head.u8()?);
                if head.u8()? != 0 || head.u8()? != 0 {
                    return None; // unknown compression or filter method
                }
                let interlace = head.u8()?;
                if interlace > 1 || !within_limits(width, height) {
                    return None;
                }
                let depths = match kind {
                    0 => [1, 2, 4, 8, 16].as_slice(),
                    2 | 4 | 6 => [8, 16].as_slice(),
                    3 => [1, 2, 4, 8].as_slice(),
                    _ => return None,
                };
                if !depths.contains(&depth) {
                    return None;
                }
                info = Some(PngInfo { width, height, depth, kind, interlace });
            }
            b"PLTE" => palette = data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => trns = data.to_vec(),
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
    }
    let info = info?;
    if info.kind == 3 && palette.is_empty() {
        return None;
    }
    let inflated = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let channels = match info.kind {
        0 | 3 => 1usize,
        4 => 2,
        2 => 3,
        _ => 4,
    };
    let bits = channels * info.depth as usize;
    let filter_bpp = (bits / 8).max(1);
    let (width, height) = (info.width as usize, info.height as usize);
    let mut pixels = alloc::vec![0u32; width * height];
    // The seven Adam7 passes as (x0, y0, dx, dy); a non-interlaced image is one pass.
    let passes: &[(usize, usize, usize, usize)] = if info.interlace == 1 {
        &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    } else {
        &[(0, 0, 1, 1)]
    };
    let mut at = 0usize;
    for &(x0, y0, dx, dy) in passes {
        if width <= x0 || height <= y0 {
            continue;
        }
        let pw = (width - x0 + dx - 1) / dx;
        let ph = (height - y0 + dy - 1) / dy;
        let row_bytes = (pw * bits + 7) / 8;
        let need = ph.checked_add(row_bytes.checked_mul(ph)?)?;
        if at + need > inflated.len() {
            return None;
        }
        let scanlines = unfilter(&inflated[at..at + need], ph, row_bytes, filter_bpp)?;
        at += need;
        for row in 0..ph {
            let mut line = alloc::vec![0u32; pw];
            png_row(&scanlines[row * row_bytes..(row + 1) * row_bytes], pw, &info, &palette, &trns, &mut line);
            for (col, &pixel) in line.iter().enumerate() {
                pixels[(y0 + row * dy) * width + (x0 + col * dx)] = pixel;
            }
        }
    }
    Some(Raster { width: width as i32, height: height as i32, pixels })
}

// ---------------------------------------------------------------- JPEG

fn jpeg(bytes: &[u8]) -> Option<Raster> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let options = DecoderOptions::new_fast()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(bytes, options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    if !within_limits(info.width as u32, info.height as u32) {
        return None;
    }
    let data = decoder.decode().ok()?;
    let colorspace = decoder.get_output_colorspace().unwrap_or(ColorSpace::RGB);
    let (width, height) = (info.width as usize, info.height as usize);
    let count = width * height;
    let mut pixels = alloc::vec![0xff00_0000u32; count];
    match colorspace {
        ColorSpace::Luma => {
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let v = data.get(i).copied().unwrap_or(0) as u32;
                *pixel = 0xff00_0000 | v << 16 | v << 8 | v;
            }
        }
        ColorSpace::RGB | ColorSpace::BGR => {
            let (rs, bs) = if colorspace == ColorSpace::RGB { (16, 0) } else { (0, 16) };
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let at = i * 3;
                if at + 2 >= data.len() {
                    break;
                }
                let (c0, c1, c2) = (data[at] as u32, data[at + 1] as u32, data[at + 2] as u32);
                *pixel = 0xff00_0000 | c0 << rs | c1 << 8 | c2 << bs;
            }
        }
        ColorSpace::RGBA | ColorSpace::BGRA | ColorSpace::ARGB => {
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let at = i * 4;
                if at + 3 >= data.len() {
                    break;
                }
                let c = [data[at] as u32, data[at + 1] as u32, data[at + 2] as u32, data[at + 3] as u32];
                *pixel = match colorspace {
                    ColorSpace::RGBA => c[3] << 24 | c[0] << 16 | c[1] << 8 | c[2],
                    ColorSpace::ARGB => c[0] << 24 | c[1] << 16 | c[2] << 8 | c[3],
                    _ => c[3] << 24 | c[2] << 16 | c[1] << 8 | c[0],
                };
            }
        }
        ColorSpace::CMYK | ColorSpace::YCCK => {
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let at = i * 4;
                if at + 3 >= data.len() {
                    break;
                }
                let (c, m, y, k) = (data[at] as u32, data[at + 1] as u32, data[at + 2] as u32, data[at + 3] as u32);
                let mix = |v: u32| (255 - v) * (255 - k) / 255;
                *pixel = 0xff00_0000 | mix(c) << 16 | mix(m) << 8 | mix(y);
            }
        }
        _ => return None,
    }
    Some(Raster { width: width as i32, height: height as i32, pixels })
}

// ---------------------------------------------------------------- GIF

struct Bits<'a> {
    data: &'a [u8],
    bit: usize,
}

impl Bits<'_> {
    /// Reads `count` bits, least significant bit first, GIF-style.
    fn read(&mut self, count: usize) -> Option<u32> {
        let mut value = 0u32;
        for n in 0..count {
            let byte = *self.data.get(self.bit / 8)?;
            value |= (((byte >> (self.bit % 8)) & 1) as u32) << n;
            self.bit += 1;
        }
        Some(value)
    }
}

/// GIF LZW decompression: the concatenated sub-block data and the minimum code size.
fn lzw(data: &[u8], min_code_size: usize, wanted: usize) -> Option<Vec<u8>> {
    if !(2..=8).contains(&min_code_size) {
        return None;
    }
    let clear = 1usize << min_code_size;
    let end = clear + 1;
    let mut bits = Bits { data, bit: 0 };
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut out = Vec::with_capacity(wanted);
    let mut code_size = min_code_size + 1;
    let mut next = end + 1;
    let mut previous: Option<usize> = None;
    // Decodes the string a code stands for into `stack` (in reverse), returning its first byte.
    fn walk(code: usize, prefix: &[u16; 4096], suffix: &[u8; 4096], literals: usize, stack: &mut Vec<u8>) -> Option<u8> {
        let mut code = code;
        let mut guard = 0;
        while code >= literals {
            if guard >= 4096 {
                return None;
            }
            guard += 1;
            if code >= 4096 {
                return None;
            }
            stack.push(suffix[code]);
            code = prefix[code] as usize;
        }
        stack.push(code as u8);
        Some(code as u8)
    }
    loop {
        if out.len() >= wanted + 4096 {
            break; // corrupt stream that never ends: plenty already
        }
        let code = bits.read(code_size)? as usize;
        if code == clear {
            code_size = min_code_size + 1;
            next = end + 1;
            previous = None;
            continue;
        }
        if code == end {
            break;
        }
        // Emits the string `code` stands for and returns its first byte.
        let emit = |code: usize, out: &mut Vec<u8>| -> Option<u8> {
            let mut stack = Vec::new();
            let first = walk(code, &prefix, &suffix, clear, &mut stack)?;
            while let Some(byte) = stack.pop() {
                out.push(byte);
            }
            Some(first)
        };
        let first = match previous {
            None => {
                if code >= clear {
                    return None;
                }
                out.push(code as u8);
                previous = Some(code);
                continue;
            }
            Some(prev) => {
                if code < next {
                    emit(code, &mut out)?
                } else if code == next {
                    // The code is the entry being added right now: the previous string
                    // followed by its own first byte.
                    let first = emit(prev, &mut out)?;
                    out.push(first);
                    first
                } else {
                    return None;
                }
            }
        };
        if let Some(prev) = previous {
            if next < 4096 {
                prefix[next] = prev as u16;
                suffix[next] = first;
                next += 1;
                // The encoder is one entry ahead of the decoder, so the width grows when
                // the decoder's table fills the current width, not when it overflows.
                if next == 1 << code_size && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        previous = Some(if code == next { next - 1 } else { code });
    }
    Some(out)
}

fn gif(bytes: &[u8]) -> Option<Raster> {
    let mut reader = Reader { bytes: &bytes[6..], at: 0 }; // skip the header
    let screen_w = reader.u16le()? as usize;
    let screen_h = reader.u16le()? as usize;
    if screen_w == 0 || screen_h == 0 || !within_limits(screen_w as u32, screen_h as u32) {
        return None;
    }
    let packed = reader.u8()?;
    reader.u8()?;
    reader.u8()?;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    if packed & 0x80 != 0 {
        let size = 2usize << (packed & 7);
        for _ in 0..size {
            palette.push([reader.u8()?, reader.u8()?, reader.u8()?]);
        }
    }
    let mut transparent: Option<usize> = None;
    loop {
        match reader.u8()? {
            0x3b => return None, // trailer before any image
            0x21 => {
                let label = reader.u8()?;
                if label == 0xf9 {
                    let _size = reader.u8()?;
                    let flags = reader.u8()?;
                    reader.u16le()?;
                    let index = reader.u8()? as usize;
                    reader.u8()?; // block terminator
                    transparent = if flags & 1 != 0 { Some(index) } else { None };
                } else {
                    loop {
                        let size = reader.u8()? as usize;
                        if size == 0 {
                            break;
                        }
                        reader.take(size)?;
                    }
                }
            }
            0x2c => {
                let left = reader.u16le()? as usize;
                let top = reader.u16le()? as usize;
                let width = reader.u16le()? as usize;
                let height = reader.u16le()? as usize;
                let flags = reader.u8()?;
                let mut table = palette.clone();
                if flags & 0x80 != 0 {
                    table.clear();
                    for _ in 0..2usize << (flags & 7) {
                        table.push([reader.u8()?, reader.u8()?, reader.u8()?]);
                    }
                }
                if width == 0 || height == 0 || width > MAX_SIDE as usize || height > MAX_SIDE as usize {
                    return None;
                }
                let min_code_size = reader.u8()? as usize;
                let mut data = Vec::new();
                loop {
                    let size = reader.u8()? as usize;
                    if size == 0 {
                        break;
                    }
                    data.extend_from_slice(reader.take(size)?);
                    if data.len() > 64 * 1024 * 1024 {
                        return None;
                    }
                }
                let indices = lzw(&data, min_code_size, width * height)?;
                if indices.len() < width * height {
                    return None;
                }
                let mut pixels = alloc::vec![0u32; screen_w * screen_h];
                for row in 0..height {
                    // Interlaced rows arrive in the order 0,8,16…, 4,12…, 2,6,10…, 1,3,5…
                    // In an interlaced GIF the rows arrive pass by pass: first rows 0, 8, 16…,
                    // then 4, 12…, then 2, 6, 10…, then the odd rows. `source` is the position
                    // of this output row in that arrival order.
                    let source = if flags & 0x40 != 0 {
                        let mut seen = 0usize;
                        let mut found = row;
                        for &(pass_start, pass_step) in &[(0usize, 8usize), (4, 8), (2, 4), (1, 2)] {
                            if row >= pass_start && (row - pass_start) % pass_step == 0 {
                                found = seen + (row - pass_start) / pass_step;
                                break;
                            }
                            if height > pass_start {
                                seen += (height - pass_start + pass_step - 1) / pass_step;
                            }
                        }
                        found
                    } else {
                        row
                    };
                    for col in 0..width {
                        let index = indices.get(source * width + col).copied().unwrap_or(0) as usize;
                        if Some(index) == transparent {
                            continue;
                        }
                        let [r, g, b] = table.get(index).copied().unwrap_or([0, 0, 0]);
                        let (x, y) = (left + col, top + row);
                        if x < screen_w && y < screen_h {
                            pixels[y * screen_w + x] = 0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
                        }
                    }
                }
                return Some(Raster { width: screen_w as i32, height: screen_h as i32, pixels });
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        assert_eq!(base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8hISE=").unwrap(), b"hello!!!");
    }

    #[test]
    fn data_urls() {
        assert_eq!(data_url("data:image/png;base64,aGVsbG8").unwrap(), b"hello");
        assert_eq!(data_url("data:text/plain,hi%20there").unwrap(), b"hi there");
        assert!(data_url("http://x").is_none());
    }
}
