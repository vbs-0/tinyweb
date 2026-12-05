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
    let html = std::fs::read_to_string(&path).unwrap();
    let mut files = Files { dir: Path::new(&path).parent().unwrap().to_path_buf(), images: Images::new() };
    let mut p = Page::parse(&html, &mut files);
    p.layout(1000, &mut files);
    println!("page height {} items {} css sheets {}", p.height(), p.display_list().items.len(), p.display_list().items.len());
    for tag in ["html", "body", "main", "article", "section"] {
        if let Some(n) = p.dom().find(tag) {
            let s = p.style(n);
            println!("tag {tag} node {n} display {:?} pos {:?} h {:?} maxh {:?} overflow {:?} rect {:?}", s.display, s.position, s.height, s.max_height, s.overflow_y, p.rect_of(n));
        }
    }
    for id in ["content", "mw-content-text", "mw-page-base", "mw-head-base", "app", "main", "root", "__next"] {
        if let Some(n) = p.dom().get_element_by_id(id) {
            let s = p.style(n);
            println!("id {id} node {n} display {:?} pos {:?} h {:?} maxh {:?} rect {:?} children {}", s.display, s.position, s.height, s.max_height, p.rect_of(n), p.dom().nodes[n].children.len());
        }
    }
    let mut hidden = 0; let mut total = 0;
    for n in p.dom().descendants(tinyweb::dom::ROOT) {
        if p.dom().tag(n).is_some() {
            total += 1;
            if p.style(n).display == tinyweb::style::Display::None { hidden += 1; }
        }
    }
    println!("elements {total} display:none {hidden}");
}
