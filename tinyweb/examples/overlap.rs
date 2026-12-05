//! `cargo run --release --example overlap -- page.html [width]`: reports pairs of text display
//! items that overlap, which nearly always means a layout bug.
use std::path::PathBuf;
use tinyweb::{layout::Item, Images, Page, Resources};

struct Files { dir: PathBuf, images: Images }
impl Resources for Files {
    fn stylesheet(&mut self, href: &str) -> Option<String> { std::fs::read_to_string(self.dir.join(href)).ok() }
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> { self.images.image_size(src) }
    fn image(&self, src: &str) -> Option<(i32, i32, &[u32])> { self.images.image(src) }
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let width: i32 = std::env::args().nth(2).and_then(|w| w.parse().ok()).unwrap_or(1000);
    let html = std::fs::read_to_string(&path).unwrap();
    let mut files = Files { dir: PathBuf::from(PathBuf::from(&path).parent().unwrap()), images: Images::new() };
    let mut p = Page::parse(&html, &mut files);
    p.set_viewport_height(610);
    p.layout(width, &mut files);
    let mut texts: Vec<(i32, i32, i32, i32, String)> = Vec::new();
    for item in &p.display_list().items {
        if let Item::Text { x, y, w, text, size, .. } = item {
            let content = text.resolve(p.dom(), &p.display_list().generated_text).chars().take(40).collect::<String>();
            texts.push((*x, *y, *w, *size, content));
        }
    }
    println!("{} text items", texts.len());
    let mut overlaps = 0;
    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            let (ax, ay, aw, ah, _) = texts[i];
            let (bx, by, bw, bh, _) = texts[j];
            let x_overlap = (ax + aw).min(bx + bw) - ax.max(bx);
            let y_overlap = (ay + ah).min(by + bh) - ay.max(by);
            if x_overlap > 8 && y_overlap > 6 && texts[i].4 != texts[j].4 {
                overlaps += 1;
                if overlaps <= 20 {
                    println!("overlap: ({ax},{ay}) {:?} <-> ({bx},{by}) {:?}", texts[i].4, texts[j].4);
                }
            }
        }
    }
    println!("{overlaps} overlapping text pairs");
}
