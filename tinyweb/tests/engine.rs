use tinyweb::layout::{Item, TextRef};
use tinyweb::{NoResources, Page};

fn render(html: &str, width: i32) -> Page {
    let mut page = Page::parse(html, &mut NoResources);
    page.layout(width, &mut NoResources);
    page
}

fn words(page: &Page) -> Vec<(i32, i32, String)> {
    page.display_list()
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { x, y, .. } => Some((*x, *y, page.display_text(item).unwrap())),
            _ => None,
        })
        .collect()
}

#[test]
fn whitespace_between_inline_elements_is_one_space() {
    let page = render("<p><b><a href=x>Hacker News</a></b>\n    <a href=y>new</a></p>", 400);
    let w = words(&page);
    assert_eq!(w.len(), 3, "{w:?}");
    // 16px text: 8 px per character, so "Hacker News" ends at x + 88 and one space follows.
    assert_eq!(w[2].0 - w[1].0, 4 * 8 + 8, "{w:?}");
}

#[test]
fn display_text_is_a_range_into_the_dom() {
    let page = render("<body style='margin:0'><p>Hello world</p>", 300);
    let refs: Vec<TextRef> = page
        .display_list()
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { text, .. } => Some(*text),
            _ => None,
        })
        .collect();
    assert_eq!(refs.len(), 2, "{refs:?}");
    let TextRef::Dom { node, start, end } = refs[0] else { panic!("the first word comes from the DOM") };
    assert_eq!(page.dom().text(node), Some("Hello world"));
    assert_eq!(&page.dom().text(node).unwrap()[start as usize..end as usize], "Hello");
    assert_eq!(page.text(&refs[1]), "world");
}

#[test]
fn display_text_applies_css_transform_without_copying_the_source() {
    let page = render("<body style='margin:0'><p style='text-transform:uppercase'>hello</p>", 300);
    let item = page.display_list().items.iter().find(|item| matches!(item, Item::Text { .. })).unwrap();
    assert_eq!(page.display_text(item).as_deref(), Some("HELLO"));
    let Item::Text { text, .. } = item else { unreachable!() };
    assert_eq!(page.text(text), "hello");
}

#[test]
fn display_text_expands_preformatted_tabs_and_drops_carriage_returns() {
    let page = render("<body style='margin:0'><pre>a\tb\r\nc</pre>", 300);
    let text: Vec<String> = page
        .display_list()
        .items
        .iter()
        .filter_map(|item| page.display_text(item))
        .collect();
    assert_eq!(text, ["a    b", "c"]);
}

#[test]
fn generated_text_lives_in_the_layout_arena() {
    let page = render("<body style='margin:0'><ol><li>one</li></ol><input placeholder='name'>", 300);
    let refs: Vec<TextRef> = page
        .display_list()
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { text, .. } => Some(*text),
            _ => None,
        })
        .collect();
    assert!(refs.iter().any(|text| matches!(text, TextRef::Generated(_))), "{refs:?}");
    let rendered: Vec<String> = page.display_list().items.iter().filter_map(|item| page.display_text(item)).collect();
    assert!(rendered.iter().any(|text| text == "1."), "{rendered:?}");
    assert!(rendered.iter().any(|text| text == "name"), "{rendered:?}");
}

#[test]
fn tiled_paint_matches_direct_paint_at_an_offset_and_scroll() {
    let page = render("<body style='margin:0'><p>one</p><p>two</p><p>three</p><p>four</p><p>five</p><p>six</p><p>seven</p><p>eight</p>", 320);
    let mut direct_pixels = vec![0x00ff_ffffu32; 340 * 220];
    let mut tiled_pixels = vec![0x00ff_ffffu32; 340 * 220];
    let mut direct = tinyweb::Canvas { pixels: &mut direct_pixels, width: 340, height: 220 };
    let mut tiled = tinyweb::Canvas { pixels: &mut tiled_pixels, width: 340, height: 220 };
    tinyweb::paint::paint(page.display_list(), page.dom(), &mut direct, 20, 10, 300, 190, 64, &NoResources, page.fonts());
    page.paint(&mut tiled, 20, 10, 300, 190, 64, &NoResources);
    let differences: Vec<(usize, u32, u32)> = direct_pixels
        .iter()
        .zip(&tiled_pixels)
        .enumerate()
        .filter_map(|(i, (a, b))| (a != b).then_some((i, *a, *b)))
        .collect();
    assert!(differences.is_empty(), "{} pixels differ; first: {:?}", differences.len(), differences.first());
}

#[test]
fn tiled_paint_matches_direct_paint_with_truetype_fonts() {
    let mut page = Page::parse("<body style='margin:0'><h1 style='text-transform:uppercase'>Title</h1><pre>a\tb</pre><p>body text</p>", &mut NoResources);
    for (file, face) in [
        ("../apps/tinyweb/fonts/DejaVuSans.ttf", tinyweb::text::Face::Regular),
        ("../apps/tinyweb/fonts/DejaVuSans-Bold.ttf", tinyweb::text::Face::Bold),
    ] {
        let bytes = std::fs::read(file).unwrap();
        page.fonts_mut().install(Box::leak(bytes.into_boxed_slice()), face);
    }
    page.layout(320, &mut NoResources);
    let mut direct_pixels = vec![0x00ff_ffffu32; 320 * 200];
    let mut tiled_pixels = vec![0x00ff_ffffu32; 320 * 200];
    let mut direct = tinyweb::Canvas { pixels: &mut direct_pixels, width: 320, height: 200 };
    let mut tiled = tinyweb::Canvas { pixels: &mut tiled_pixels, width: 320, height: 200 };
    tinyweb::paint::paint(page.display_list(), page.dom(), &mut direct, 0, 0, 320, 200, 32, &NoResources, page.fonts());
    page.paint(&mut tiled, 0, 0, 320, 200, 32, &NoResources);
    assert_eq!(direct_pixels, tiled_pixels);
}

#[test]
fn tiled_paint_reuses_tiles_while_scrolling() {
    let page = render("<body style='margin:0'><p>one</p><p>two</p><p>three</p><p>four</p><p>five</p><p>six</p><p>seven</p><p>eight</p>", 320);
    let mut pixels = vec![0u32; 320 * 200];
    let mut canvas = tinyweb::Canvas { pixels: &mut pixels, width: 320, height: 200 };

    page.paint(&mut canvas, 0, 0, 320, 200, 0, &NoResources);
    let first = page.tile_stats();
    assert!(first.rendered > 0, "the first paint rasterizes visible tiles");
    assert_eq!(first.reused, 0);

    page.paint(&mut canvas, 0, 0, 320, 200, 0, &NoResources);
    let second = page.tile_stats();
    assert_eq!(second.rendered, first.rendered, "the same viewport needs no new tiles");
    assert!(second.reused >= first.rendered, "all visible tiles were reused");

    page.paint(&mut canvas, 0, 0, 320, 200, 128, &NoResources);
    let third = page.tile_stats();
    assert!(third.rendered > second.rendered, "scrolling into a new tile row rasterizes it");
    assert!(third.reused > second.reused, "the overlapping row is blitted from cache");
}

#[test]
fn text_wraps_at_the_viewport_width() {
    let page = render("<body style='margin:0'><p style='margin:0'>aaaa bbbb cccc dddd</p>", 80);
    let w = words(&page);
    assert_eq!(w.len(), 4);
    assert_eq!((w[0].0, w[1].0), (0, 40));
    assert!(w[2].1 > w[0].1, "the third word is on a new line: {w:?}");
}

#[test]
fn nested_lists_are_nested() {
    let page = render("<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>", 400);
    let w = words(&page);
    let x = |name: &str| w.iter().find(|(_, _, t)| t == name).unwrap().0;
    assert!(x("b") > x("a"), "{w:?}");
    assert_eq!(x("a"), x("c"));
}

#[test]
fn links_can_be_found_by_position() {
    let page = render("<body style='margin:0'><p style='margin:0'><a href='/go'>click</a> not</p>", 300);
    assert_eq!(page.link_at(10, 5), Some("/go"));
    assert_eq!(page.link_at(100, 5), None);
}

#[test]
fn css_cascade_uses_specificity_and_importance() {
    let page = render(
        "<style>p { color: red } #a { color: blue } .b { color: green !important } </style><p id=a class=b style='color: yellow'>x</p>",
        300,
    );
    let color = page.display_list().items.iter().find_map(|i| if let Item::Text { color, .. } = i { Some(*color) } else { None }).unwrap();
    assert_eq!(color, 0xff00_8000, "!important beats the inline style and the id");
}

#[test]
fn media_queries_follow_the_viewport() {
    let html = "<style>p { color: black } @media (max-width: 500px) { p { color: red } }</style><p>x</p>";
    let color = |width| render(html, width).display_list().items.iter().find_map(|i| if let Item::Text { color, .. } = i { Some(*color) } else { None }).unwrap();
    assert_eq!(color(800), 0xff00_0000);
    assert_eq!(color(400), 0xffff_0000);
}

#[test]
fn tables_share_the_width() {
    let page = render("<body style='margin:0'><table width=100% cellspacing=0><tr><td>left</td><td>right</td></tr></table>", 400);
    let w = words(&page);
    assert!(w[1].0 > 100, "the second cell starts well to the right: {w:?}");
}

#[test]
fn urls_resolve_like_a_browser() {
    use tinyweb::url::resolve;
    assert_eq!(resolve("https://a.com/x/y.html", "z.html"), "https://a.com/x/z.html");
    assert_eq!(resolve("https://a.com/x/y.html", "../z"), "https://a.com/z");
    assert_eq!(resolve("https://a.com/x/y.html", "/top"), "https://a.com/top");
    assert_eq!(resolve("https://a.com/x/y.html", "//b.com/q"), "https://b.com/q");
    assert_eq!(resolve("https://a.com/x/y.html?q=1", "?r=2"), "https://a.com/x/y.html?r=2");
    assert_eq!(resolve("https://a.com/x/", "http://c.com"), "http://c.com");
}

#[test]
fn broken_markup_never_panics() {
    for html in ["", "<", "<<<>>>", "<p><b>unclosed", "</div></p></b>", "<a href='x", "<style>p{", "<table><td>x", "&#x110000; &bogus; &", "<ul><li><ul><li>"] {
        let _ = render(html, 200);
    }
}
