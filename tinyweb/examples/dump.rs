//! `cargo run --example dump -- page.html [width]`: prints the display list, for debugging layout.
use tinyweb::layout::Item;
use tinyweb::{NoResources, Page};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let html = std::fs::read_to_string(&args[1]).expect("cannot read the page");
    let width: i32 = args.get(2).and_then(|w| w.parse().ok()).unwrap_or(800);
    let mut page = Page::parse(&html, &mut NoResources);
    page.layout(width, &mut NoResources);
    for item in &page.display_list().items {
        match item {
            Item::Rect { x, y, w, h, color } => println!("rect  {x},{y} {w}x{h} {color:08x}"),
            Item::Text { x, y, size, color, .. } => println!("text  {x},{y} size {size} {color:08x} {:?}", page.display_text(item).unwrap_or_default()),
            Item::Image { x, y, w, h, src, .. } => println!("image {x},{y} {w}x{h} {src}"),
            other => {
                let (x0, y0, x1, y1) = other.bounds();
                println!("other {x0},{y0} {}x{}", x1 - x0, y1 - y0);
            }
        }
    }
    println!("height {}", page.height());
}
