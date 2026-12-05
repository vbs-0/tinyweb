//! `cargo run --release --example perf -- page.html [width]`: times layout, hover restyle, repaint.
use std::time::Instant;
use tinyweb::{Canvas, Page, Resources};

struct Files {
    directory: std::path::PathBuf,
}

impl Resources for Files {
    fn stylesheet(&mut self, href: &str) -> Option<String> {
        std::fs::read_to_string(self.directory.join(href)).ok()
    }
}

struct NoImages;
impl Resources for NoImages {}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let html = std::fs::read_to_string(&args[1]).expect("cannot read the page");
    let width: i32 = args.get(2).and_then(|w| w.parse().ok()).unwrap_or(960);
    let resources = args.get(3).map(|d| Files { directory: d.into() });
    let (vw, vh) = (width, 610);
    let mut owned = resources.unwrap_or(Files { directory: std::path::PathBuf::from("/nonexistent") });
    let mut page = Page::parse(&html, &mut owned);
    page.set_viewport_height(vh);

    let t = Instant::now();
    page.layout(width, &mut owned);
    println!("layout        {:>7.2} ms  ({} items, {} px tall)", t.elapsed().as_secs_f64() * 1000.0, page.display_list().items.len(), page.height());

    let mut pixels = vec![0u32; (vw * vh) as usize];
    let mut canvas = Canvas { pixels: &mut pixels, width: vw as usize, height: vh as usize };
    let t = Instant::now();
    page.paint(&mut canvas, 0, 0, vw, vh, 0, &owned);
    println!("paint (cold)  {:>7.2} ms", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now();
    page.paint(&mut canvas, 0, 0, vw, vh, 0, &owned);
    println!("paint (tiles) {:>7.2} ms", t.elapsed().as_secs_f64() * 1000.0);

    let links = page.display_list().links.clone();
    if let Some(link) = links.iter().find(|l| l.y > 0 && l.y < page.height()) {
        let t = Instant::now();
        page.set_hover(Some(link.node));
        println!("hover restyle {:>7.2} ms  (node {})", t.elapsed().as_secs_f64() * 1000.0, link.node);
        let t = Instant::now();
        let redone = page.refresh(&mut owned);
        println!("hover refresh {:>7.2} ms  (relaid out: {})", t.elapsed().as_secs_f64() * 1000.0, redone);
        let t = Instant::now();
        page.paint(&mut canvas, 0, 0, vw, vh, 0, &owned);
        println!("hover paint   {:>7.2} ms", t.elapsed().as_secs_f64() * 1000.0);
    }
    let t = Instant::now();
    page.set_hover(None);
    page.refresh(&mut owned);
    page.paint(&mut canvas, 0, 0, vw, vh, 0, &owned);
    println!("unhover total {:>7.2} ms", t.elapsed().as_secs_f64() * 1000.0);
}
