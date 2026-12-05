//! `cargo run --release --example rectdump -- page.html [width]`: prints the rect and key style
//! of every element with an id or class, so layout bugs can be bisected against expectations.
use std::path::{Path, PathBuf};
use tinyweb::{Images, Page, Resources};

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
    let mut files = Files { dir: Path::new(&path).parent().unwrap().to_path_buf(), images: Images::new() };
    let mut p = Page::parse(&html, &mut files);
    let vh: i32 = std::env::var("VH").ok().and_then(|v| v.parse().ok()).unwrap_or(610);
    p.set_viewport_height(vh);
    let whtrace = std::env::var("TWHTRACE").is_ok();
    if std::env::var("TWHTRACE").is_ok() {
        for line in p.height_trace(&mut files) {
            println!("HTRACE {line}");
        }
    }
    p.layout(width, &mut files);
    if whtrace {
        for line in p.height_trace(&mut files) {
            println!("HTRACE {line}");
        }
    }
    println!("page {}x{} items {}", width, p.height(), p.display_list().items.len());
    let ids: Vec<String> = std::env::args().skip(3).collect();
    for n in p.dom().descendants(tinyweb::dom::ROOT) {
        if p.dom().tag(n).is_none() { continue; }
        let id = p.dom().attr(n, "id").unwrap_or("");
        if ids.is_empty() {
            if id.is_empty() && p.dom().attr(n, "class").is_none() { continue; }
        } else if !ids.iter().any(|w| w == id) {
            continue;
        }
        let s = p.style(n);
        let cls = p.dom().attr(n, "class").unwrap_or("");
        let label = if id.is_empty() { format!(".{}", cls.replace(' ', ".")) } else { format!("#{id}") };
        let parent = p.dom().nodes[n].parent.map(|pp| format!("{}#{:?}", p.dom().tag(pp).unwrap_or("?"), p.dom().attr(pp, "class").unwrap_or(""))).unwrap_or_default();
        println!("{} <{}> display {:?} pos {:?} h {:?} rect {:?} parent {}",
            label, p.dom().tag(n).unwrap_or("?"), s.display, s.position, s.height, p.rect_of(n), parent);
    }
}
