//! A forgiving HTML parser: a tokenizer and a tree builder. It does not implement the whole HTML5
//! algorithm; it handles what real pages need to render: void elements, raw text elements, the full
//! named-entity table, implied end tags, a synthesised `html`, `head` and `body`, table foster
//! parenting, `<template>` content and fragment parsing for `innerHTML`.

use crate::dom::{Dom, NodeId, NodeKind, ROOT};
use crate::entities::{LEGACY, NAMED};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct ParseOptions {
    /// Scripting is on, so `<noscript>` content is raw text that is never rendered.
    pub scripting: bool,
}

impl Default for ParseOptions {
    fn default() -> ParseOptions {
        ParseOptions { scripting: false }
    }
}

/// Code points 0x80..0x9F in numeric references mean the windows-1252 characters, per the spec.
const C1: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}',
    '\u{8d}', '\u{17d}', '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2dc}', '\u{2122}',
    '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

fn numeric_reference(code: u32) -> char {
    match code {
        0 => '\u{fffd}',
        0x80..=0x9f => C1[(code - 0x80) as usize],
        _ => char::from_u32(code).unwrap_or('\u{fffd}'),
    }
}

fn named_reference(name: &str) -> Option<&'static str> {
    NAMED.binary_search_by(|(key, _)| (*key).cmp(name)).ok().map(|at| NAMED[at].1)
}

/// Decodes the reference at the start of `rest` (which begins with `&`): the characters and how many
/// bytes of `rest` it used. In an attribute, a legacy name without `;` followed by `=` or a letter
/// is left alone, so `?a=1&copy=2` keeps its text.
fn reference_at(rest: &str, in_attribute: bool) -> Option<(String, usize)> {
    let bytes = rest.as_bytes();
    if bytes.get(1) == Some(&b'#') {
        let hex = matches!(bytes.get(2), Some(b'x' | b'X'));
        let start = if hex { 3 } else { 2 };
        let mut end = start;
        while end < bytes.len() && (if hex { bytes[end].is_ascii_hexdigit() } else { bytes[end].is_ascii_digit() }) && end - start < 10 {
            end += 1;
        }
        if end == start {
            return None;
        }
        let code = u32::from_str_radix(&rest[start..end], if hex { 16 } else { 10 }).ok().unwrap_or(0x11_0000);
        let used = end + (bytes.get(end) == Some(&b';')) as usize;
        return Some((numeric_reference(code).to_string(), used));
    }
    let mut end = 1;
    while end < bytes.len() && bytes[end].is_ascii_alphanumeric() && end < 34 {
        end += 1;
    }
    if end == 1 {
        return None;
    }
    if bytes.get(end) == Some(&b';') {
        if let Some(text) = named_reference(&rest[1..end]) {
            return Some((text.to_string(), end + 1));
        }
    }
    let mut cut = end;
    while cut > 1 {
        let name = &rest[1..cut];
        if LEGACY.binary_search(&name).is_ok() {
            let next = bytes.get(cut).copied().unwrap_or(0);
            if in_attribute && (next == b'=' || next.is_ascii_alphanumeric()) {
                return None;
            }
            return named_reference(name).map(|text| (text.to_string(), cut));
        }
        cut -= 1;
    }
    None
}

fn decode(input: &str, in_attribute: bool) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match reference_at(rest, in_attribute) {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Replaces `&name;`, `&#123;` and `&#x1F;` with the characters they stand for.
pub fn decode_entities(input: &str) -> String {
    decode(input, false)
}

enum Token {
    Start { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    End(String),
    Text(String),
    Doctype(String),
}

fn find_ci(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&at| hay[at..at + needle.len()].eq_ignore_ascii_case(needle))
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.') || byte >= 0x80
}

fn is_raw_text(name: &str, options: &ParseOptions) -> bool {
    matches!(name, "script" | "style" | "textarea" | "title" | "xmp" | "iframe" | "noembed" | "noframes") || (name == "noscript" && options.scripting)
}

fn tokenize(src: &str, options: &ParseOptions) -> Vec<Token> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut text_start = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' || i + 1 >= bytes.len() {
            i += 1;
            continue;
        }
        let next = bytes[i + 1];
        if !(next == b'!' || next == b'?' || next == b'/' || next.is_ascii_alphabetic()) {
            i += 1;
            continue;
        }
        if text_start < i {
            out.push(Token::Text(decode(&src[text_start..i], false)));
        }
        if src[i..].starts_with("<!--") {
            let body = i + 4;
            i = match src[body..].find("-->") {
                Some(end) => body + end + 3,
                None => bytes.len(),
            };
        } else if next == b'!' || next == b'?' {
            let end = bytes[i..].iter().position(|&b| b == b'>').map_or(bytes.len(), |end| i + end + 1);
            if next == b'!' && src[i..end].len() >= 9 && src[i + 2..i + 9].eq_ignore_ascii_case("doctype") {
                out.push(Token::Doctype(src[i + 9..end - 1].trim().to_ascii_lowercase()));
            }
            i = end;
        } else if next == b'/' {
            let mut j = i + 2;
            while j < bytes.len() && is_name_byte(bytes[j]) {
                j += 1;
            }
            let name = src[i + 2..j].to_ascii_lowercase();
            i = bytes[j..].iter().position(|&b| b == b'>').map_or(bytes.len(), |end| j + end + 1);
            if !name.is_empty() {
                out.push(Token::End(name));
            }
        } else {
            let mut j = i + 1;
            while j < bytes.len() && is_name_byte(bytes[j]) {
                j += 1;
            }
            let name = src[i + 1..j].to_ascii_lowercase();
            let mut attrs = Vec::new();
            let mut self_closing = false;
            loop {
                while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'/') {
                    self_closing = bytes[j] == b'/';
                    j += 1;
                }
                if j >= bytes.len() {
                    break;
                }
                if bytes[j] == b'>' {
                    j += 1;
                    break;
                }
                self_closing = false;
                let start = j;
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() && !matches!(bytes[j], b'=' | b'>' | b'/') {
                    j += 1;
                }
                let key = src[start..j].to_ascii_lowercase();
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut value = String::new();
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        let from = j + 1;
                        let end = bytes[from..].iter().position(|&b| b == quote).map_or(bytes.len(), |end| from + end);
                        value = decode(&src[from..end], true);
                        j = (end + 1).min(bytes.len());
                    } else {
                        let from = j;
                        while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                            j += 1;
                        }
                        value = decode(&src[from..j], true);
                    }
                }
                if !key.is_empty() && !attrs.iter().any(|(existing, _)| *existing == key) {
                    attrs.push((key, value));
                }
            }
            i = j;
            let raw = is_raw_text(&name, options);
            out.push(Token::Start { name: name.clone(), attrs, self_closing });
            if raw && !self_closing {
                let needle = alloc::format!("</{name}");
                let end = find_ci(bytes, needle.as_bytes(), i).unwrap_or(bytes.len());
                if i < end {
                    let body = &src[i..end];
                    let literal = matches!(name.as_str(), "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript");
                    out.push(Token::Text(if literal { body.to_string() } else { decode(body, false) }));
                }
                i = bytes[end..].iter().position(|&b| b == b'>').map_or(bytes.len(), |gt| end + gt + 1);
                out.push(Token::End(name));
            }
        }
        text_start = i;
    }
    if text_start < bytes.len() {
        out.push(Token::Text(decode(&src[text_start..], false)));
    }
    out
}

pub fn is_void(tag: &str) -> bool {
    matches!(tag, "area" | "base" | "basefont" | "bgsound" | "br" | "col" | "embed" | "frame" | "hr" | "img" | "input" | "keygen" | "link" | "meta" | "param" | "source" | "track" | "wbr")
}

fn closes_p(tag: &str) -> bool {
    matches!(
        tag,
        "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption"
            | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hgroup" | "hr" | "main" | "menu" | "nav"
            | "ol" | "p" | "pre" | "section" | "summary" | "table" | "ul" | "li" | "dd" | "dt" | "listing" | "xmp"
    )
}

fn is_head_tag(tag: &str) -> bool {
    matches!(tag, "title" | "meta" | "link" | "style" | "script" | "base" | "noscript" | "template")
}

fn is_boundary(tag: &str) -> bool {
    matches!(tag, "table" | "td" | "th" | "caption" | "button" | "object" | "body" | "html" | "template" | "select")
}

fn is_table_content(tag: &str) -> bool {
    matches!(tag, "caption" | "colgroup" | "col" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "script" | "style" | "template")
}

fn is_table_parent(tag: &str) -> bool {
    matches!(tag, "table" | "tbody" | "thead" | "tfoot" | "tr")
}

fn is_svg_shape(tag: &str) -> bool {
    matches!(tag, "path" | "circle" | "rect" | "line" | "use" | "ellipse" | "polygon" | "polyline" | "stop" | "image" | "g" | "mask" | "symbol" | "defs")
}

struct Builder {
    dom: Dom,
    stack: Vec<NodeId>,
    html: NodeId,
    head: Option<NodeId>,
    body: Option<NodeId>,
    fragment: bool,
}

impl Builder {
    fn new() -> Builder {
        let mut dom = Dom::new();
        let html = dom.add(ROOT, NodeKind::Element { tag: "html".to_string(), attrs: Vec::new() });
        Builder { dom, stack: alloc::vec![html], html, head: None, body: None, fragment: false }
    }

    /// A builder for markup that goes inside an existing element: no `html`/`head`/`body` is made
    /// and everything lands under the root of a scratch document. Table and select contexts get a
    /// stand-in container so the table rules (implied `tbody`, option handling) apply; the caller
    /// lifts the container's children out afterwards.
    fn fragment(context: &str) -> (Builder, Option<NodeId>) {
        let mut dom = Dom::new();
        let mut stack = alloc::vec![ROOT];
        let mut container = None;
        let wrapper = match context {
            "table" => Some("table"),
            "tbody" | "thead" | "tfoot" => Some("tbody"),
            "tr" => Some("tr"),
            "select" | "optgroup" => Some("select"),
            "colgroup" => Some("colgroup"),
            _ => None,
        };
        if let Some(tag) = wrapper {
            let id = dom.add(ROOT, NodeKind::Element { tag: tag.to_string(), attrs: Vec::new() });
            stack.push(id);
            container = Some(id);
        }
        (Builder { dom, stack, html: ROOT, head: None, body: Some(ROOT), fragment: true }, container)
    }

    fn element(tag: &str, attrs: Vec<(String, String)>) -> NodeKind {
        NodeKind::Element { tag: tag.to_string(), attrs }
    }

    fn tag_at(&self, depth: usize) -> &str {
        self.dom.tag(self.stack[depth]).unwrap_or("")
    }

    fn current_tag(&self) -> &str {
        self.tag_at(self.stack.len() - 1)
    }

    fn open_head(&mut self) -> NodeId {
        let head = match self.head {
            Some(head) => head,
            None => {
                let head = self.dom.add(self.html, Self::element("head", Vec::new()));
                self.head = Some(head);
                head
            }
        };
        self.stack.truncate(1);
        self.stack.push(head);
        head
    }

    fn open_body(&mut self, attrs: Vec<(String, String)>) {
        if self.body.is_none() {
            let body = self.dom.add(self.html, Self::element("body", attrs));
            self.body = Some(body);
            self.stack.truncate(1);
            self.stack.push(body);
        }
    }

    /// Where a new node goes: the open element, except that stray content directly inside a table
    /// is moved to just before the table, as a browser does.
    fn insertion_point(&self, tag_or_text: Option<&str>) -> (NodeId, Option<NodeId>) {
        let top = *self.stack.last().unwrap();
        let allowed = match tag_or_text {
            Some(tag) => is_table_content(tag),
            None => false,
        };
        if self.fragment_aware_table_parent() && !allowed {
            if let Some(table) = self.stack.iter().rev().copied().find(|&n| self.dom.tag(n) == Some("table")) {
                if let Some(parent) = self.dom.nodes[table].parent {
                    return (parent, Some(table));
                }
            }
        }
        (top, None)
    }

    fn fragment_aware_table_parent(&self) -> bool {
        is_table_parent(self.current_tag())
    }

    fn attach(&mut self, kind: NodeKind, tag: Option<&str>) -> NodeId {
        let (parent, before) = self.insertion_point(tag);
        match before {
            None => self.dom.add(parent, kind),
            Some(table) => {
                let id = self.dom.create(kind);
                let at = self.dom.nodes[parent].children.iter().position(|&c| c == table).unwrap_or(self.dom.nodes[parent].children.len());
                self.dom.nodes[parent].children.insert(at, id);
                self.dom.nodes[id].parent = Some(parent);
                id
            }
        }
    }

    fn insert(&mut self, tag: &str, attrs: Vec<(String, String)>, void: bool) -> NodeId {
        let id = self.attach(Self::element(tag, attrs), Some(tag));
        if !void {
            self.stack.push(id);
        }
        id
    }

    /// Pops open elements down to (and including) the nearest one named in `tags`, giving up at a `stops` element.
    fn pop_to(&mut self, tags: &[&str], stops: &[&str]) {
        for depth in (1..self.stack.len()).rev() {
            let name = self.tag_at(depth);
            if tags.contains(&name) {
                self.stack.truncate(depth);
                return;
            }
            if stops.contains(&name) {
                return;
            }
        }
    }

    fn in_scope(&self, tag: &str, stops: &[&str]) -> bool {
        for depth in (1..self.stack.len()).rev() {
            let name = self.tag_at(depth);
            if name == tag {
                return true;
            }
            if stops.contains(&name) {
                return false;
            }
        }
        false
    }

    fn in_template(&self) -> bool {
        self.stack.iter().any(|&n| self.dom.tag(n) == Some("template"))
    }

    fn in_svg(&self) -> bool {
        self.stack.iter().any(|&n| self.dom.tag(n) == Some("svg"))
    }

    fn start(&mut self, name: &str, attrs: Vec<(String, String)>, self_closing: bool) {
        let name = if name == "image" && !self.in_svg() { "img" } else { name };
        match name {
            "html" => {
                if !self.fragment {
                    for (key, value) in attrs {
                        if let NodeKind::Element { attrs, .. } = &mut self.dom.nodes[self.html].kind {
                            if !attrs.iter().any(|(k, _)| *k == key) {
                                attrs.push((key, value));
                            }
                        }
                    }
                }
                return;
            }
            "head" => {
                if self.body.is_none() {
                    self.open_head();
                }
                return;
            }
            "body" => {
                if self.body.is_none() {
                    self.open_body(attrs);
                }
                return;
            }
            "frameset" | "frame" => return,
            _ => {}
        }
        if self.body.is_none() && !self.in_template() {
            if is_head_tag(name) {
                self.open_head();
                let id = self.insert(name, attrs, is_void(name));
                if name == "template" {
                    let fragment = self.dom.add(id, NodeKind::Fragment);
                    self.stack.push(fragment);
                }
                return;
            }
            self.open_body(Vec::new());
        }
        if closes_p(name) {
            self.pop_to(&["p"], &["table", "td", "th", "caption", "button", "object", "body", "html", "template", "select"]);
        }
        if self.in_scope("select", &["table", "td", "th", "caption", "body", "html", "template"]) {
            match name {
                "option" | "optgroup" | "script" | "template" => {}
                "select" => {
                    self.pop_to(&["select"], &["body", "html"]);
                    return;
                }
                "input" | "textarea" => self.pop_to(&["select"], &["body", "html"]),
                _ => return,
            }
        }
        match name {
            "li" => self.pop_to(&["li"], &["ul", "ol", "menu", "dir", "table", "td", "th", "body", "html"]),
            "dt" | "dd" => self.pop_to(&["dt", "dd"], &["dl", "table", "td", "th", "body", "html"]),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if matches!(self.current_tag(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                    self.stack.pop();
                }
            }
            "tr" => {
                self.pop_to(&["tr"], &["table", "tbody", "thead", "tfoot", "body", "html"]);
                if self.current_tag() == "table" {
                    self.insert("tbody", Vec::new(), false);
                }
            }
            "td" | "th" => {
                self.pop_to(&["td", "th"], &["tr", "table", "body", "html"]);
                if matches!(self.current_tag(), "table" | "tbody" | "thead" | "tfoot") {
                    if self.current_tag() == "table" {
                        self.insert("tbody", Vec::new(), false);
                    }
                    self.insert("tr", Vec::new(), false);
                }
            }
            "thead" | "tbody" | "tfoot" => {
                self.pop_to(&["thead", "tbody", "tfoot"], &["table", "body", "html"]);
                if self.current_tag() == "tr" {
                    self.stack.pop();
                }
            }
            "caption" | "colgroup" => self.pop_to(&["caption", "colgroup"], &["table", "body", "html"]),
            "option" => self.pop_to(&["option"], &["select", "optgroup", "body", "html"]),
            "optgroup" => self.pop_to(&["optgroup"], &["select", "body", "html"]),
            "a" => self.pop_to(&["a"], &["table", "td", "th", "button", "body", "html"]),
            "button" => self.pop_to(&["button"], &["table", "td", "th", "body", "html"]),
            "form" => {
                if self.in_scope("form", &["table", "td", "th", "body", "html", "template"]) {
                    return;
                }
            }
            "nobr" => self.pop_to(&["nobr"], &["table", "td", "th", "body", "html"]),
            _ => {}
        }
        let void = is_void(name) || (self_closing && (is_svg_shape(name) || self.in_svg()));
        let id = self.insert(name, attrs, void);
        if name == "template" {
            let fragment = self.dom.add(id, NodeKind::Fragment);
            self.stack.push(fragment);
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "html" | "body" => return,
            "head" => {
                if self.body.is_none() {
                    self.stack.truncate(1);
                }
                return;
            }
            "br" => {
                self.start("br", Vec::new(), true);
                return;
            }
            _ => {}
        }
        let Some(depth) = (1..self.stack.len()).rev().find(|&depth| self.tag_at(depth) == name) else {
            if name == "p" && self.body.is_some() {
                self.insert("p", Vec::new(), false);
                self.stack.pop();
            }
            return;
        };
        if !is_boundary(name) && (depth + 1..self.stack.len()).any(|inner| is_boundary(self.tag_at(inner))) {
            return;
        }
        self.stack.truncate(depth);
    }

    fn text(&mut self, text: String) {
        if self.body.is_none() && !self.in_template() {
            if text.trim().is_empty() {
                return;
            }
            let in_head = self.stack.len() > 1 && self.current_tag() != "html";
            if !in_head {
                self.open_body(Vec::new());
            }
        }
        let (parent, before) = self.insertion_point(None);
        if before.is_none() {
            if let Some(&last) = self.dom.nodes[parent].children.last() {
                if let NodeKind::Text(existing) = &mut self.dom.nodes[last].kind {
                    existing.push_str(&text);
                    return;
                }
            }
        } else if text.trim().is_empty() {
            let top = *self.stack.last().unwrap();
            self.dom.add(top, NodeKind::Text(text));
            return;
        }
        self.attach(NodeKind::Text(text), None);
    }
}

fn is_quirks(doctype: &str) -> bool {
    let d = doctype;
    if !d.starts_with("html") {
        return true;
    }
    d.contains("html 3.2") || d.contains("html 2.0") || d.contains("html 4.0 transitional") || d.contains("html 4.01 frameset") || (d.contains("html 4.01 transitional") && !d.contains("http://"))
}

fn run(builder: &mut Builder, source: &str, options: &ParseOptions) {
    let mut seen_doctype = false;
    for token in tokenize(source, options) {
        match token {
            Token::Doctype(text) => {
                if !seen_doctype && !builder.fragment {
                    seen_doctype = true;
                    builder.dom.quirks = is_quirks(&text);
                }
            }
            Token::Start { name, attrs, self_closing } => builder.start(&name, attrs, self_closing),
            Token::End(name) => builder.end(&name),
            Token::Text(text) => builder.text(text),
        }
    }
}

/// Parses a document. Never fails: broken markup becomes the tree a browser would roughly build.
pub fn parse(source: &str) -> Dom {
    parse_with(source, &ParseOptions::default())
}

pub fn parse_with(source: &str, options: &ParseOptions) -> Dom {
    let mut builder = Builder::new();
    builder.dom.quirks = true;
    run(&mut builder, source, options);
    builder.open_body(Vec::new());
    builder.dom.take_touched();
    builder.dom
}

/// Parses markup that goes inside an element named `context` (as `innerHTML` does). The nodes come
/// back as the children of the root of the returned scratch document; copy them out with
/// [`Dom::import`].
pub fn parse_fragment(source: &str, context: &str, options: &ParseOptions) -> Dom {
    let (mut builder, container) = Builder::fragment(context);
    run(&mut builder, source, options);
    if let Some(container) = container {
        let moving = core::mem::take(&mut builder.dom.nodes[container].children);
        builder.dom.nodes[ROOT].children.retain(|&c| c != container);
        builder.dom.nodes[container].parent = None;
        for child in moving {
            builder.dom.nodes[child].parent = Some(ROOT);
            builder.dom.nodes[ROOT].children.push(child);
        }
    }
    builder.dom.take_touched();
    builder.dom
}
