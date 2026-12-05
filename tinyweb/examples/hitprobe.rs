//! Hit-test a page at given coordinates and report the node chain plus nearby link boxes.
use std::path::Path;
use tinyweb::dom;
use tinyweb::{Images, Page, Resources};

struct Files { dir: std::path::PathBuf, images: Images }
impl Resources for Files {
    fn stylesheet(&mut self, href: &str) -> Option<String> { std::fs::read_to_string(self.dir.join(href)).ok() }
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> { self.images.image_size(src) }
    fn image(&self, src: &str) -> Option<(i32, i32, &[u32])> { self.images.image(src) }
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let x: i32 = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(140);
    let y: i32 = std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(68);
    let html = std::fs::read_to_string(&path).unwrap();
    let mut files = Files { dir: Path::new(&path).parent().unwrap().to_path_buf(), images: Images::new() };
    let mut p = Page::parse(&html, &mut files);
    p.set_viewport_height(610);
    p.layout(1000, &mut files);

    println!("hit_test({x},{y}) = {:?}", p.hit_test(x, y, 0));
    if let Some(n) = p.hit_test(x, y, 0) {
        let mut up = Some(n);
        while let Some(id) = up {
            let tag = p.dom().tag(id).unwrap_or("?");
            let cls = p.dom().attr(id, "class").unwrap_or("");
            println!("  {tag} class={cls}");
            up = p.dom().nodes[id].parent;
        }
    }
    // all anchors: in the dom at all? in rects?
    let mut total = 0;
    let mut with_rect = 0;
    for n in p.dom().descendants(dom::ROOT) {
        if p.dom().tag(n) == Some("a") {
            total += 1;
            if let Some((ax, ay, aw, ah)) = p.rect_of(n) {
                with_rect += 1;
                if total < 40 && ay > 30 && ay < 200 {
                    println!("story-anchor node={} rect=({ax},{ay},{aw}x{ah}) href={}", n, p.dom().attr(n, "href").unwrap_or(""));
                }
            }
        }
    }
    println!("anchors: {total} in dom, {with_rect} with rects");
    // is the anchor a descendant of the hit span at all?
    if let Some(n) = p.hit_test(x, y, 0) {
        let inside: Vec<String> = p.dom().descendants(n).into_iter().filter(|&c| p.dom().tag(c).is_some()).map(|c| p.dom().tag(c).unwrap_or("?").to_string()).collect();
        println!("span descendants: {inside:?}");
    }
}
