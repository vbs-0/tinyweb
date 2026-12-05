use tinyweb::{Action, Key, NoResources, Page};

fn page(html: &str, width: i32) -> Page {
    let mut page = Page::parse(html, &mut NoResources);
    page.layout(width, &mut NoResources);
    page
}

fn rect(page: &Page, id: &str) -> (i32, i32, i32, i32) {
    let node = page.dom().get_element_by_id(id).unwrap_or_else(|| panic!("no #{id}"));
    page.rect_of(node).unwrap_or_else(|| panic!("#{id} has no box"))
}

#[test]
fn a_float_pushes_text_to_its_side() {
    let p = page("<body style='margin:0'><div style='float:left;width:100px;height:50px'></div><p id=t style='margin:0'>word</p>", 400);
    let first_word_x = p.display_list().items.iter().find_map(|i| if let tinyweb::layout::Item::Text { x, .. } = i { Some(*x) } else { None }).unwrap();
    assert!(first_word_x >= 100, "text starts beside the float, at {first_word_x}");
}

#[test]
fn flex_items_share_the_main_axis_by_their_grow_factors() {
    let p = page("<body style='margin:0'><div style='display:flex'><div id=a style='flex:1'>a</div><div id=b style='flex:2'>b</div></div>", 300);
    let (a, b) = (rect(&p, "a"), rect(&p, "b"));
    assert_eq!((a.0, a.2), (0, 100));
    assert_eq!((b.0, b.2), (100, 200));
}

#[test]
fn flex_column_with_a_growing_child_fills_the_container() {
    let p = page("<body style='margin:0'><div id=c style='display:flex;flex-direction:column;height:300px'><div id=top style='height:50px'></div><div id=fill style='flex:1'></div></div>", 200);
    assert_eq!(rect(&p, "c").3, 300);
    assert_eq!(rect(&p, "fill").3, 250);
}

#[test]
fn grid_tracks_split_the_width() {
    let p = page("<body style='margin:0'><div style='display:grid;grid-template-columns:1fr 2fr;column-gap:30px'><div id=a>a</div><div id=b>b</div></div>", 330);
    let (a, b) = (rect(&p, "a"), rect(&p, "b"));
    assert_eq!((a.0, a.2), (0, 100));
    assert_eq!((b.0, b.2), (130, 200));
}

#[test]
fn absolute_boxes_are_placed_in_their_containing_block() {
    let p = page("<body style='margin:0'><div id=r style='position:relative;margin-left:40px;width:200px;height:100px'><div id=a style='position:absolute;left:10px;top:5px;width:30px;height:20px'></div></div>", 400);
    let r = rect(&p, "r");
    let a = rect(&p, "a");
    assert_eq!((a.0, a.1, a.2, a.3), (r.0 + 10, r.1 + 5, 30, 20));
}

#[test]
fn adjacent_vertical_margins_collapse() {
    let p = page("<body style='margin:0'><div id=a style='height:10px;margin-bottom:30px'></div><div id=b style='height:10px;margin-top:20px'></div>", 200);
    assert_eq!(rect(&p, "b").1 - rect(&p, "a").1, 10 + 30, "the larger margin wins");
}

#[test]
fn custom_properties_and_calc_resolve() {
    let p = page("<style>:root{--w:100px} #a{width:calc(var(--w) + 20px);height:calc(50% - 5px)}</style><body style='margin:0'><div id=a></div>", 400);
    assert_eq!(rect(&p, "a").2, 120);
}

#[test]
fn percent_and_max_width_scale_boxes() {
    let p = page("<body style='margin:0'><div id=a style='width:50%'></div><div id=b style='max-width:120px'></div><div id=c style='width:200px;margin:0 auto'></div>", 400);
    assert_eq!(rect(&p, "a").2, 200);
    assert_eq!(rect(&p, "b").2, 120);
    assert_eq!(rect(&p, "c").0, 100, "auto margins centre it");
}

#[test]
fn table_rowspan_makes_a_cell_span_rows() {
    let p = page("<body style='margin:0'><table cellspacing=0 cellpadding=0><tr><td id=t rowspan=2>x</td><td>a</td></tr><tr><td>b</td></tr></table>", 300);
    let t = rect(&p, "t");
    assert!(t.3 >= 2 * 14, "the tall cell covers both rows: {t:?}");
}

#[test]
fn hit_testing_finds_the_topmost_element() {
    let p = page("<body style='margin:0'><button id=b>Go</button><div id=d style='position:absolute;left:0;top:200px;width:50px;height:50px'></div>", 300);
    let (x, y, w, h) = rect(&p, "b");
    let b = p.dom().get_element_by_id("b").unwrap();
    assert_eq!(p.hit_test(x + w / 2, y + h / 2, 0), Some(b), "a bordered button must be hittable");
    let d = p.dom().get_element_by_id("d").unwrap();
    assert_eq!(p.hit_test(10, 210, 0), Some(d));
    assert_eq!(p.hit_test(10, 10 + 400, 0), None);
}

#[test]
fn typing_edits_the_focused_field_and_enter_submits_the_form() {
    let mut p = page("<body><form action='/s?old=1' method=get><input id=q name=q><input type=checkbox id=c name=c value=on><input type=submit name=go value=Go></form>", 400);
    let q = p.dom().get_element_by_id("q").unwrap();
    let (x, y, w, h) = rect(&p, "q");
    assert!(matches!(p.default_action(p.hit_test(x + 3, y + h / 2, 0).unwrap(), x + 3), Action::Focus(n) if n == q));
    for c in "hi there".chars() {
        assert_eq!(p.key(Key::Char(c)), Action::Changed);
    }
    p.key(Key::Backspace);
    assert_eq!(p.dom().value(q), "hi ther");
    let _ = w;
    p.refresh(&mut NoResources);
    let c = p.dom().get_element_by_id("c").unwrap();
    assert_eq!(p.default_action(c, 0), Action::Changed);
    assert!(p.dom().checked(c));
    let Action::Submit { form, submitter } = p.key(Key::Enter) else { panic!("Enter in a text field submits") };
    p.set_base("http://example.com/dir/page");
    let s = p.submission(form, submitter);
    assert_eq!((s.method.as_str(), s.url.as_str()), ("GET", "http://example.com/s?q=hi+ther&c=on"));
}

#[test]
fn mutations_restyle_and_relayout() {
    let mut p = page("<style>.big{width:300px}</style><body style='margin:0'><div id=a style='width:100px'></div>", 400);
    assert_eq!(rect(&p, "a").2, 100);
    let a = p.dom().get_element_by_id("a").unwrap();
    p.dom_mut().remove_attr(a, "style");
    p.dom_mut().set_attr(a, "class", "big");
    assert!(p.refresh(&mut NoResources));
    assert_eq!(rect(&p, "a").2, 300);
    let extra = p.dom_mut().create_element("div");
    p.dom_mut().set_attr(extra, "id", "n");
    p.dom_mut().set_attr(extra, "style", "height:40px");
    let body = p.dom().find("body").unwrap();
    p.dom_mut().append_child(body, extra).unwrap();
    assert!(p.refresh(&mut NoResources));
    assert_eq!(rect(&p, "n").3, 40);
    assert!(!p.refresh(&mut NoResources), "nothing changed, nothing redone");
}

#[test]
fn inline_blocks_sit_on_the_baseline_and_wrap() {
    let p = page("<body style='margin:0'><span id=a style='display:inline-block;width:60px;height:20px'></span><span id=b style='display:inline-block;width:60px;height:20px'></span><span id=c style='display:inline-block;width:60px;height:20px'></span>", 130);
    let (a, c) = (rect(&p, "a"), rect(&p, "c"));
    assert_eq!(a.1, rect(&p, "b").1, "the first two share a line");
    assert!(c.1 > a.1, "the third wraps to the next line");
}

#[test]
fn hover_restyles_the_matching_ancestor_and_what_inherits_from_it() {
    let mut p = page(
        "<style>.card{color:#000} .card:hover{color:#f00} a:hover{background:#0f0}</style>\
         <body><div class=card id=c><a id=l href=x>link</a><span id=s>sibling</span></div>\
         <div id=other>outside</div></body>",
        400,
    );
    let link = p.dom().get_element_by_id("l").unwrap();
    let sibling = p.dom().get_element_by_id("s").unwrap();
    let outside = p.dom().get_element_by_id("other").unwrap();
    p.set_hover(Some(link));
    p.refresh(&mut NoResources);
    assert_eq!(p.style(sibling).color, 0xffff_0000, "a sibling inherits the hovered card's colour");
    assert_eq!(p.style(outside).color, 0xff00_0000, "elements outside the card keep their colour");
    p.set_hover(None);
    p.refresh(&mut NoResources);
    assert_eq!(p.style(sibling).color, 0xff00_0000, "leaving the card restores it");
}

#[test]
fn a_page_without_hover_rules_does_not_restyle_on_pointer_moves() {
    let mut p = page("<style>a{color:#00f}</style><body><a id=l href=x>link</a>", 400);
    let link = p.dom().get_element_by_id("l").unwrap();
    p.set_hover(Some(link));
    assert!(!p.is_stale(), "no dynamic selector, so nothing to restyle");
}

#[test]
fn hover_only_restyles_up_to_the_matching_ancestor() {
    let mut p = page("<style>.row:hover{background:#eee}</style><body><div class=row id=r><a id=l href=x>link</a></div><div id=far><a id=l2 href=y>other</a></div>", 400);
    let link = p.dom().get_element_by_id("l").unwrap();
    let far = p.dom().get_element_by_id("l2").unwrap();
    let before = p.style(far).background;
    p.set_hover(Some(link));
    p.refresh(&mut NoResources);
    assert_eq!(p.style(p.dom().get_element_by_id("r").unwrap()).background, 0xffee_eeee);
    assert_eq!(p.style(far).background, before, "an unrelated subtree is untouched");
}

#[test]
fn a_percent_height_on_html_and_body_does_not_clip_the_document() {
    // Real sites (Wikipedia included) set this. The root and body boxes stay a viewport tall, but
    // the document still scrolls over the article below them.
    let p = page(
        "<style>html, body { height: 100%; margin: 0 } .article { height: 1400px }</style>\
         <body><div class=article>long</div></body>",
        800,
    );
    assert!(p.height() >= 1400, "page height is {} but the content is 1400 tall", p.height());
}

#[test]
fn overflow_hidden_clips_the_page_extent() {
    let p = page(
        "<style>body { margin: 0 } .box { height: 100px; overflow: hidden } .content { height: 900px }</style>\
         <body><div class=box><div class=content>hidden</div></div></body>",
        800,
    );
    assert_eq!(p.height(), 100, "overflow hidden clips its content out of the page extent");
}

#[test]
fn hover_restyles_a_sibling_joined_by_a_combinator() {
    // `.x:hover + .y` restyles an element outside the hovered one's subtree, so the restyle has
    // to climb to the parent. Wikipedia ships exactly this shape for its radio controls.
    let mut p = page(
        "<style>.x:hover+.y{color:#f00}</style>         <body><div><input class=x id=i><span class=y id=t>label</span></div></body>",
        400,
    );
    let input = p.dom().get_element_by_id("i").unwrap();
    let text = p.dom().get_element_by_id("t").unwrap();
    assert_eq!(p.style(text).color, 0xff00_0000, "plain before hover");
    p.set_hover(Some(input));
    p.refresh(&mut NoResources);
    assert_eq!(p.style(text).color, 0xffff_0000, "the sibling follows the hover");
    p.set_hover(None);
    p.refresh(&mut NoResources);
    assert_eq!(p.style(text).color, 0xff00_0000, "and back when the pointer leaves");
}

#[test]
fn a_focus_rule_does_not_make_every_element_a_hover_restyle_candidate() {
    // A bare :focus rule matches every element type, but hover changes cannot alter focus
    // matches, so hovering plain content must not restyle anything.
    let mut p = page("<style>:focus{outline:2px solid blue} a:hover{color:#f00}</style>                      <body><p id=t>plain text</p><a id=l href=x>link</a></body>", 400);
    let text = p.dom().get_element_by_id("t").unwrap();
    p.set_hover(Some(text));
    assert!(!p.is_stale(), "plain content is no hover candidate even with a bare :focus rule");
}
#[test]
fn a_column_flex_item_does_not_shrink_below_its_content() {
    // CSS Flexbox 4.5: the automatic minimum size of a non-clipped item is its content-based
    // minimum size, so content taller than the container overflows instead of collapsing.
    let p = page(
        "<body style='margin:0'><div style='display:flex;flex-direction:column;height:100px'>         <div id=item><div style='height:180px'></div></div><div id=sib>x</div></div>",
        400,
    );
    assert_eq!(rect(&p, "item").3, 180, "the item keeps its content height");
    assert!(rect(&p, "sib").1 >= 180, "the sibling starts after the overflowing content, at {:?}", rect(&p, "sib"));
}

#[test]
fn a_growing_column_item_with_zero_basis_still_holds_its_content() {
    // `flex: 1` means `flex-basis: 0`, but the basis does not cap the automatic minimum size:
    // the `main { flex: 1 }` sticky-footer pattern must not crush the page's main content.
    let p = page(
        "<body style='margin:0'><div style='display:flex;flex-direction:column;height:100px'>         <div id=grower style='flex:1'><div style='height:180px'></div></div><div id=foot>f</div></div>",
        400,
    );
    assert_eq!(rect(&p, "grower").3, 180, "base size zero still floors at content height");
}

#[test]
fn a_clipped_column_flex_item_may_shrink() {
    // Items with non-visible overflow are allowed to shrink below their content.
    let p = page(
        "<body style='margin:0'><div style='display:flex;flex-direction:column;height:100px'>         <div id=item style='overflow:hidden'><div style='height:180px'></div></div><div id=sib style='height:40px'>x</div></div>",
        400,
    );
    assert!(rect(&p, "item").3 < 180, "a clipped item shrinks, got {:?}", rect(&p, "item"));
}
