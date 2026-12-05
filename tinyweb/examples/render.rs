//! `cargo run --release --example render -- page.html out.png [width] [height]`
//!
//! Renders a page with the engine and writes the result as a PNG, so the engine can be developed and
//! tested on any computer without a window system.

use std::path::{Path, PathBuf};
use std::{env, fs};
use tinyweb::{Canvas, Images, Page, Resources};

struct Files {
    directory: PathBuf,
    images: Images,
}

impl Resources for Files {
    fn stylesheet(&mut self, href: &str) -> Option<String> {
        fs::read_to_string(self.directory.join(href)).ok()
    }
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> {
        self.images.image_size(src)
    }
    fn image(&self, src: &str) -> Option<(i32, i32, &[u32])> {
        self.images.image(src)
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn write_png(path: &Path, pixels: &[u32], width: usize, height: usize) {
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for row in pixels.chunks(width) {
        raw.push(0);
        for &pixel in row {
            raw.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]);
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&(width as u32).to_be_bytes());
    header.extend_from_slice(&(height as u32).to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
    chunk(&mut png, b"IEND", &[]);
    fs::write(path, png).expect("cannot write the PNG");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: render <page.html> <out.png> [width] [height]");
        std::process::exit(2);
    }
    let width: i32 = args.get(3).and_then(|w| w.parse().ok()).unwrap_or(800);
    let max_height: i32 = args.get(4).and_then(|h| h.parse().ok()).unwrap_or(0);
    let html = fs::read_to_string(&args[1]).expect("cannot read the page");
    let mut files = Files { directory: Path::new(&args[1]).parent().map(Path::to_path_buf).unwrap_or_default(), images: Images::new() };
    let mut page = Page::parse(&html, &mut files);
    // Install the DejaVu typefaces when they are next to the TinyOS app, so host renders match
    // what the app draws. Tinyweb still works without them, on its bitmap fallback.
    let fonts_dir = Path::new("../apps/tinyweb/fonts");
    for (file, mono) in [("DejaVuSans.ttf", false), ("DejaVuSans-Bold.ttf", false), ("DejaVuSansMono.ttf", true)] {
        if let Ok(bytes) = fs::read(fonts_dir.join(file)) {
            use tinyweb::text::Face;
            let face = if file.contains("Mono") { Face::Mono } else if file.contains("Bold") { Face::Bold } else { Face::Regular };
            let _ = mono;
            page.fonts_mut().install(Box::leak(bytes.into_boxed_slice()), face);
        }
    }
    for src in page.image_sources() {
        let path = files.directory.join(&src);
        files.images.load(&src, || fs::read(&path).ok());
    }
    page.layout(width, &mut files);
    eprintln!("{} images decoded", files.images.len());
    let height = if max_height > 0 { max_height } else { page.height().max(1) };
    let mut pixels = vec![0u32; width as usize * height as usize];
    let mut canvas = Canvas { pixels: &mut pixels, width: width as usize, height: height as usize };
    canvas.fill(0xff_ffff);
    page.paint(&mut canvas, 0, 0, width, height, 0, &files);
    write_png(Path::new(&args[2]), &pixels, width as usize, height as usize);
    println!("{}: {}x{} (page is {} px tall), {} display items, {} links", page.title(), width, height, page.height(), page.display_list().items.len(), page.display_list().links.len());
}
