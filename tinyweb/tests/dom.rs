use tinyweb::dom::{Dom, DomError, Listener, NodeKind, Touch, ROOT};
use tinyweb::html::{self, decode_entities, ParseOptions};

fn doc(source: &str) -> Dom {
    html::parse(source)
}

fn body(dom: &Dom) -> usize {
    dom.find("body").unwrap()
}

#[test]
fn full_entity_table_and_numeric_references() {
    assert_eq!(decode_entities("&amp; &lt;b&gt; &eacute; &hearts; &rarr; &NotEqualTilde;"), "& <b> é ♥ → ≂̸");
    assert_eq!(decode_entities("&#65;&#x42;&#67 &#x20AC;"), "ABC €");
    assert_eq!(decode_entities("&#150;&#0;"), "\u{2013}\u{fffd}");
    assert_eq!(decode_entities("&copy 2020 &bogus; &"), "\u{a9} 2020 &bogus; &");
}

#[test]
fn attribute_values_keep_ambiguous_legacy_references() {
    let dom = doc("<a href='?a=1&copy=2&amp;b=3'>x</a>");
    let a = dom.find("a").unwrap();
    assert_eq!(dom.attr(a, "href"), Some("?a=1&copy=2&b=3"));
}

#[test]
fn serialization_round_trips() {
    let source = "<div id=\"a\" class=\"x y\"><p>Hi &amp; <b>there</b></p><br><img src=\"i.png\"></div>";
    let dom = doc(source);
    let div = dom.get_element_by_id("a").unwrap();
    assert_eq!(dom.outer_html(div), "<div id=\"a\" class=\"x y\"><p>Hi &amp; <b>there</b></p><br><img src=\"i.png\"></div>");
    assert_eq!(dom.inner_html(div), "<p>Hi &amp; <b>there</b></p><br><img src=\"i.png\">");
}

#[test]
fn mutation_moves_nodes_and_logs_touches() {
    let mut dom = doc("<ul id=l><li>a</li><li>b</li></ul><p id=p>x</p>");
    dom.take_touched();
    let ul = dom.get_element_by_id("l").unwrap();
    let p = dom.get_element_by_id("p").unwrap();
    let first = dom.first_child(ul).unwrap();
    dom.append_child(p, first).unwrap();
    assert_eq!(dom.inner_html(ul), "<li>b</li>");
    assert_eq!(dom.inner_html(p), "x<li>a</li>");
    let touched = dom.take_touched().unwrap();
    assert!(touched.contains(&Touch::Children(ul)) && touched.contains(&Touch::Children(p)), "{touched:?}");
    assert!(dom.take_touched().unwrap().is_empty(), "taking the log clears it");
}

#[test]
fn cycles_and_bad_references_are_refused() {
    let mut dom = doc("<div id=a><span id=b></span></div>");
    let a = dom.get_element_by_id("a").unwrap();
    let b = dom.get_element_by_id("b").unwrap();
    assert_eq!(dom.append_child(b, a), Err(DomError::Hierarchy));
    let text = dom.create_text("t");
    assert_eq!(dom.append_child(text, a), Err(DomError::Hierarchy));
    let stray = dom.create_element("i");
    assert_eq!(dom.insert_before(a, text, Some(stray)), Err(DomError::NotFound));
}

#[test]
fn fragments_move_their_children_in_order() {
    let mut dom = doc("<ul id=l><li>z</li></ul>");
    let ul = dom.get_element_by_id("l").unwrap();
    let fragment = dom.create(NodeKind::Fragment);
    for name in ["a", "b", "c"] {
        let li = dom.create_element("li");
        let text = dom.create_text(name);
        dom.append_child(li, text).unwrap();
        dom.append_child(fragment, li).unwrap();
    }
    let reference = dom.first_child(ul);
    dom.insert_before(ul, fragment, reference).unwrap();
    assert_eq!(dom.inner_html(ul), "<li>a</li><li>b</li><li>c</li><li>z</li>");
    assert!(dom.nodes[fragment].children.is_empty());
}

#[test]
fn replace_remove_and_clone() {
    let mut dom = doc("<div id=d><b id=old>1</b><i>2</i></div>");
    let d = dom.get_element_by_id("d").unwrap();
    let old = dom.get_element_by_id("old").unwrap();
    let new = dom.create_element("u");
    dom.replace_child(d, new, old).unwrap();
    assert_eq!(dom.inner_html(d), "<u></u><i>2</i>");
    assert!(!dom.is_connected(old));
    let copy = dom.clone_node(d, true);
    assert_eq!(dom.outer_html(copy), "<div id=\"d\"><u></u><i>2</i></div>");
    assert!(dom.nodes[copy].parent.is_none());
    dom.remove_child(new);
    assert_eq!(dom.inner_html(d), "<i>2</i>");
}

#[test]
fn inner_html_parses_fragments_in_context() {
    let mut dom = doc("<div id=d>old</div><table id=t></table><select id=s></select>");
    let options = ParseOptions::default();
    let d = dom.get_element_by_id("d").unwrap();
    dom.set_inner_html(d, "<p class=a>one</p> two <!-- c --><b>3</b>", &options);
    assert_eq!(dom.inner_html(d), "<p class=\"a\">one</p> two <b>3</b>");
    let t = dom.get_element_by_id("t").unwrap();
    dom.set_inner_html(t, "<tr><td>x</td><td>y</td></tr>", &options);
    assert_eq!(dom.inner_html(t), "<tbody><tr><td>x</td><td>y</td></tr></tbody>");
    let s = dom.get_element_by_id("s").unwrap();
    dom.set_inner_html(s, "<option value=1>One<option selected>Two", &options);
    assert_eq!(dom.options(s).len(), 2);
    assert_eq!(dom.value(s), "Two", "the selected option wins");
}

#[test]
fn insert_adjacent_html_positions() {
    let mut dom = doc("<div id=d><i>mid</i></div>");
    let d = dom.get_element_by_id("d").unwrap();
    let i = dom.first_child(d).unwrap();
    let o = ParseOptions::default();
    dom.insert_adjacent_html(i, "beforebegin", "<a>1</a>", &o).unwrap();
    dom.insert_adjacent_html(i, "afterend", "<a>4</a>", &o).unwrap();
    dom.insert_adjacent_html(d, "afterbegin", "<a>0</a>", &o).unwrap();
    dom.insert_adjacent_html(d, "beforeend", "<a>5</a>", &o).unwrap();
    assert_eq!(dom.inner_html(d), "<a>0</a><a>1</a><i>mid</i><a>4</a><a>5</a>");
}

#[test]
fn stray_table_content_is_foster_parented() {
    let dom = doc("<table><tr><td>cell</td></tr>stray<div id=x>hi</div></table>");
    let body = body(&dom);
    let kinds: Vec<String> = dom.nodes[body]
        .children
        .iter()
        .map(|&c| match &dom.nodes[c].kind {
            NodeKind::Text(t) => format!("text:{t}"),
            NodeKind::Element { tag, .. } => tag.clone(),
            _ => "?".into(),
        })
        .collect();
    assert_eq!(kinds, ["text:stray", "div", "table"], "stray text and the div move in front of the table");
}

#[test]
fn a_bare_cell_gets_its_row_and_body() {
    let dom = doc("<table><td>a<td>b</table>");
    let table = dom.find("table").unwrap();
    assert_eq!(dom.inner_html(table), "<tbody><tr><td>a</td><td>b</td></tr></tbody>");
}

#[test]
fn template_content_is_a_separate_fragment() {
    let dom = doc("<template id=t><p>inert</p></template><p>live</p>");
    let t = dom.get_element_by_id("t").unwrap();
    let content = dom.template_content(t).unwrap();
    assert_eq!(dom.inner_html(content), "<p>inert</p>");
    assert_eq!(dom.find_all("p").len(), 2, "find walks the tree, template content included");
}

#[test]
fn noscript_is_text_only_when_scripting() {
    let with = html::parse_with("<noscript><img src=x></noscript>", &ParseOptions { scripting: true });
    assert!(with.find("img").is_none());
    let without = html::parse_with("<noscript><img src=x></noscript>", &ParseOptions { scripting: false });
    assert!(without.find("img").is_some());
}

#[test]
fn html_element_attributes_are_kept() {
    let dom = doc("<!doctype html><html lang=en class=dark><body>x");
    let root = dom.find("html").unwrap();
    assert_eq!(dom.attr(root, "class"), Some("dark"));
    assert!(!dom.quirks);
    assert!(doc("<p>no doctype").quirks);
}

#[test]
fn headings_and_selects_close_like_a_browser() {
    let dom = doc("<h1>one<h2>two</h2>");
    assert_eq!(dom.find_all("h1").len(), 1);
    assert_eq!(dom.find_all("h2").len(), 1);
    assert_eq!(dom.nodes[dom.find("h2").unwrap()].parent, dom.find("body"), "the h2 is not inside the h1");
}

#[test]
fn queries_by_tag_class_and_id() {
    let dom = doc("<div id=a class='x y'><p class=x>1</p><p>2</p></div><span class='x'>3</span>");
    let a = dom.get_element_by_id("a").unwrap();
    assert_eq!(dom.elements_by_tag(a, "p").len(), 2);
    assert_eq!(dom.elements_by_class(ROOT, "x").len(), 3);
    assert_eq!(dom.elements_by_class(ROOT, "x y").len(), 1);
    assert!(dom.get_element_by_id("missing").is_none());
}

#[test]
fn listeners_are_kept_per_node_and_deduplicated() {
    let mut dom = doc("<button id=b>go</button>");
    let b = dom.get_element_by_id("b").unwrap();
    let click = |handle| Listener { event: "click".into(), capture: false, once: false, passive: false, handle };
    dom.add_listener(b, click(1));
    dom.add_listener(b, click(1));
    dom.add_listener(b, click(2));
    assert_eq!(dom.listeners(b, "click").len(), 2);
    assert!(dom.has_listener(b, "click") && !dom.has_listener(b, "keydown"));
    dom.remove_listener(b, "click", false, 1);
    assert_eq!(dom.listeners(b, "click").iter().map(|l| l.handle).collect::<Vec<_>>(), [2]);
    assert_eq!(dom.event_path(b), [b, dom.nodes[b].parent.unwrap(), dom.find("html").unwrap(), ROOT]);
}

#[test]
fn form_values_checks_and_submission_data() {
    let mut dom = doc(
        "<form id=f><input name=q value='a b'><input type=checkbox name=c value=1 checked><input type=checkbox name=d>\
         <input type=radio name=r value=x><input type=radio name=r value=y checked>\
         <textarea name=t>hello</textarea><select name=s><option value=1>A<option value=2 selected>B</select>\
         <input name=off value=z disabled><input type=submit name=go value=Go></form>",
    );
    let f = dom.get_element_by_id("f").unwrap();
    let pairs = dom.form_data(f, None);
    let flat: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
    assert_eq!(flat, ["q=a b", "c=1", "r=y", "t=hello", "s=2"]);
    let q = dom.descendants(f).into_iter().find(|&n| dom.attr(n, "name") == Some("q")).unwrap();
    dom.set_value(q, "new");
    let radios: Vec<usize> = dom.descendants(f).into_iter().filter(|&n| dom.attr(n, "name") == Some("r")).collect();
    dom.set_checked(radios[0], true);
    assert!(!dom.checked(radios[1]), "checking a radio unchecks its group");
    let submit = dom.descendants(f).into_iter().find(|&n| dom.attr(n, "name") == Some("go")).unwrap();
    let pairs = dom.form_data(f, Some(submit));
    assert_eq!(tinyweb::dom::encode_pairs(&pairs), "q=new&c=1&r=x&t=hello&s=2&go=Go");
    assert_eq!(tinyweb::dom::url_encode("a b&c=d/é"), "a+b%26c%3Dd%2F%C3%A9");
}

#[test]
fn text_content_replaces_children() {
    let mut dom = doc("<div id=d><b>x</b><i>y</i></div>");
    let d = dom.get_element_by_id("d").unwrap();
    assert_eq!(dom.text_content(d), "xy");
    dom.set_text_content(d, "plain <text>");
    assert_eq!(dom.inner_html(d), "plain &lt;text&gt;");
    dom.set_text_content(d, "");
    assert!(dom.nodes[d].children.is_empty());
}

#[test]
fn charsets_decode() {
    use tinyweb::charset::{charset_of, decode};
    assert_eq!(decode(b"caf\xc3\xa9", None), "café");
    assert_eq!(decode(b"caf\xe9", None), "café", "invalid UTF-8 falls back to windows-1252");
    assert_eq!(decode(b"\xef\xbb\xbfhi", None), "hi");
    assert_eq!(decode(b"\xff\xfeh\0i\0", None), "hi");
    assert_eq!(decode(b"\xcf\xf0\xe8\xe2\xe5\xf2", Some("text/html; charset=windows-1251")), "Привет");
    assert_eq!(decode(b"<meta charset=iso-8859-1>\xe9", None), "<meta charset=iso-8859-1>é");
    assert_eq!(charset_of("text/html; Charset=\"UTF-8\"; x=y"), Some("UTF-8"));
}
