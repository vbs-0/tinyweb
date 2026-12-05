//! The box tree: a transient arena built from the DOM and the computed styles for one layout pass.
//! It inserts what CSS says boxes need and the DOM does not have: anonymous block and table
//! wrappers, generated `::before`/`::after` content, list markers, blockified flex and grid items.

use super::Input;
use crate::dom::{NodeId, NodeKind};
use crate::style::{Display, Float, ListStyle, Position, Style};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub type BoxId = usize;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BoxKind {
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    RowGroup,
    Row,
    Cell,
    Caption,
    /// A run of characters: a DOM text node or generated text.
    Text,
    Break,
    Image,
    /// An `input`, `select` or `textarea`: sized and drawn by the engine.
    Control,
    /// `iframe`, `video`, `canvas`, `svg` and friends: a sized, empty replaced box.
    Placeholder,
}

impl BoxKind {
    pub fn is_inline_level(self) -> bool {
        matches!(self, BoxKind::Inline | BoxKind::InlineBlock | BoxKind::InlineFlex | BoxKind::InlineGrid | BoxKind::InlineTable | BoxKind::Text | BoxKind::Break | BoxKind::Image | BoxKind::Control | BoxKind::Placeholder)
    }

    pub fn is_replaced(self) -> bool {
        matches!(self, BoxKind::Image | BoxKind::Control | BoxKind::Placeholder)
    }

    pub fn is_table_part(self) -> bool {
        matches!(self, BoxKind::RowGroup | BoxKind::Row | BoxKind::Cell | BoxKind::Caption)
    }
}

pub struct LBox {
    pub kind: BoxKind,
    pub node: Option<NodeId>,
    pub style: Rc<Style>,
    pub children: Vec<BoxId>,
    /// The characters of a generated text box (`::before` content, list markers).
    pub text: Option<String>,
    /// The image address of an `Image` box, resolved against the document.
    pub src: Option<String>,
    /// The enclosing `<a href>` element, for link rectangles.
    pub link: Option<NodeId>,
    pub anonymous: bool,
    /// A list marker drawn inside the first line.
    pub marker: bool,
}

pub struct BoxTree {
    pub boxes: Vec<LBox>,
    pub root: BoxId,
}

impl BoxTree {
    /// Out of flow: taken out of normal flow and positioned later.
    pub fn is_out_of_flow(&self, id: BoxId) -> bool {
        let s = &self.boxes[id].style;
        s.is_out_of_flow() && self.boxes[id].kind != BoxKind::Text
    }

    pub fn is_float(&self, id: BoxId) -> bool {
        self.boxes[id].style.float != Float::None && !self.is_out_of_flow(id) && self.boxes[id].kind != BoxKind::Text
    }

    /// In normal flow and block-level.
    pub fn is_block_level(&self, id: BoxId) -> bool {
        !self.boxes[id].kind.is_inline_level() && !self.is_out_of_flow(id) && !self.is_float(id)
    }

    pub fn is_inline_in_flow(&self, id: BoxId) -> bool {
        self.boxes[id].kind.is_inline_level() && !self.is_out_of_flow(id) && !self.is_float(id)
    }
}

struct Builder<'a, 'b> {
    input: &'a Input<'b>,
    boxes: Vec<LBox>,
}

pub fn build(input: &Input) -> BoxTree {
    let mut builder = Builder { input, boxes: Vec::new() };
    let root_node = input.dom.find("html").unwrap_or(crate::dom::ROOT);
    let roots = builder.node(root_node, None);
    let root = match roots.first() {
        Some(&root) => root,
        None => {
            let style = Rc::new(Style::root());
            builder.push(LBox { kind: BoxKind::Block, node: None, style, children: Vec::new(), text: None, src: None, link: None, anonymous: true, marker: false })
        }
    };
    BoxTree { boxes: builder.boxes, root }
}

fn kind_of(display: Display) -> Option<BoxKind> {
    Some(match display {
        Display::None | Display::Contents | Display::TableColumn => return None,
        Display::Block | Display::ListItem => BoxKind::Block,
        Display::Inline => BoxKind::Inline,
        Display::InlineBlock => BoxKind::InlineBlock,
        Display::Flex => BoxKind::Flex,
        Display::InlineFlex => BoxKind::InlineFlex,
        Display::Grid => BoxKind::Grid,
        Display::InlineGrid => BoxKind::InlineGrid,
        Display::Table => BoxKind::Table,
        Display::InlineTable => BoxKind::InlineTable,
        Display::TableRowGroup => BoxKind::RowGroup,
        Display::TableRow => BoxKind::Row,
        Display::TableCell => BoxKind::Cell,
        Display::TableCaption => BoxKind::Caption,
    })
}

fn is_whitespace_text(b: &LBox, input: &Input) -> bool {
    b.kind == BoxKind::Text && b.node.and_then(|n| input.dom.text(n)).is_some_and(|t| t.trim().is_empty()) && !b.style.white_space.keeps_spaces()
}

/// Evaluates a `content` value: strings, `attr(name)`, quotes. Counters and images give nothing.
fn content_text(raw: &str, input: &Input, node: NodeId) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let starts = |at: usize, word: &str| chars.len() >= at + word.len() && chars[at..at + word.len()].iter().zip(word.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b));
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' || c == '\'' {
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\\' {
                    i += 1;
                    let mut hex = String::new();
                    while i < chars.len() && chars[i].is_ascii_hexdigit() && hex.len() < 6 {
                        hex.push(chars[i]);
                        i += 1;
                    }
                    if !hex.is_empty() {
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            out.push(ch);
                        }
                        if i < chars.len() && chars[i].is_whitespace() {
                            i += 1;
                        }
                    } else if i < chars.len() {
                        if chars[i] != '\n' {
                            out.push(chars[i]);
                        }
                        i += 1;
                    }
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            i += 1;
        } else if starts(i, "attr(") {
            let close = chars[i..].iter().position(|&ch| ch == ')').map_or(chars.len(), |p| i + p);
            let name: String = chars[i + 5..close.min(chars.len())].iter().collect();
            out.push_str(input.dom.attr(node, name.trim()).unwrap_or(""));
            i = close + 1;
        } else if starts(i, "open-quote") {
            out.push('\u{201c}');
            i += 10;
        } else if starts(i, "close-quote") {
            out.push('\u{201d}');
            i += 11;
        } else if c.is_whitespace() {
            i += 1;
        } else {
            // counter(...), url(...) and keywords generate nothing here.
            let mut depth = 0;
            while i < chars.len() && !(chars[i].is_whitespace() && depth == 0) {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        }
    }
    out
}

fn roman(mut n: i32, upper: bool) -> String {
    if n <= 0 || n >= 4000 {
        return n.to_string();
    }
    let table = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut out = String::new();
    for (value, text) in table {
        while n >= value {
            out.push_str(text);
            n -= value;
        }
    }
    if upper { out.to_ascii_uppercase() } else { out }
}

fn alpha_label(n: i32, upper: bool) -> String {
    if n <= 0 {
        return n.to_string();
    }
    let mut n = n - 1;
    let mut out = String::new();
    loop {
        out.insert(0, (b'a' + (n % 26) as u8) as char);
        n = n / 26 - 1;
        if n < 0 {
            break;
        }
    }
    if upper { out.to_ascii_uppercase() } else { out }
}

/// The text of a list marker for the item at `index` (1-based), or `None` for shape markers.
pub(super) fn marker_text(style: ListStyle, index: i32) -> Option<String> {
    Some(match style {
        ListStyle::Decimal => alloc::format!("{index}."),
        ListStyle::LowerAlpha => alloc::format!("{}.", alpha_label(index, false)),
        ListStyle::UpperAlpha => alloc::format!("{}.", alpha_label(index, true)),
        ListStyle::LowerRoman => alloc::format!("{}.", roman(index, false)),
        ListStyle::UpperRoman => alloc::format!("{}.", roman(index, true)),
        _ => return None,
    })
}

impl Builder<'_, '_> {
    fn push(&mut self, b: LBox) -> BoxId {
        self.boxes.push(b);
        self.boxes.len() - 1
    }

    fn make(&mut self, kind: BoxKind, node: Option<NodeId>, style: Rc<Style>, link: Option<NodeId>) -> BoxId {
        self.push(LBox { kind, node, style, children: Vec::new(), text: None, src: None, link, anonymous: false, marker: false })
    }

    fn anonymous_block(&mut self, parent_style: &Style, children: Vec<BoxId>, link: Option<NodeId>) -> BoxId {
        let mut style = parent_style.inherit();
        style.display = Display::Block;
        let id = self.make(BoxKind::Block, None, Rc::new(style), link);
        self.boxes[id].anonymous = true;
        self.boxes[id].children = children;
        id
    }

    fn node(&mut self, node: NodeId, link: Option<NodeId>) -> Vec<BoxId> {
        let dom = self.input.dom;
        match &dom.nodes[node].kind {
            NodeKind::Text(text) => {
                if text.is_empty() {
                    return Vec::new();
                }
                let style = self.input.styles.styles.get(node).cloned().unwrap_or_else(|| Rc::new(Style::root().inherit()));
                alloc::vec![self.make(BoxKind::Text, Some(node), style, link)]
            }
            NodeKind::Element { .. } => self.element(node, link),
            _ => Vec::new(),
        }
    }

    fn image_source(&self, node: NodeId) -> String {
        let dom = self.input.dom;
        let mut src = dom.attr(node, "src").unwrap_or("").trim().to_string();
        let lazy = ["data-src", "data-original", "data-lazy-src", "data-lazy"].into_iter().find_map(|name| dom.attr(node, name).filter(|v| !v.trim().is_empty()));
        if let Some(lazy) = lazy {
            let placeholder = src.is_empty() || src.starts_with("data:image/gif") || src.starts_with("data:image/svg") || src.contains("placeholder") || src.contains("blank.");
            if placeholder {
                src = lazy.trim().to_string();
            }
        }
        if src.is_empty() {
            if let Some(set) = dom.attr(node, "srcset").or_else(|| dom.attr(node, "data-srcset")) {
                src = set.split(',').next().and_then(|c| c.split_whitespace().next()).unwrap_or("").to_string();
            }
        }
        if src.is_empty() || src.starts_with("data:") {
            return src;
        }
        crate::url::resolve(self.input.base, &src)
    }

    fn element(&mut self, node: NodeId, link: Option<NodeId>) -> Vec<BoxId> {
        let dom = self.input.dom;
        let style = self.input.styles.styles.get(node).cloned().unwrap_or_else(|| Rc::new(Style::root()));
        let tag = dom.tag(node).unwrap_or("").to_string();
        let link = if tag == "a" && dom.has_attr(node, "href") { Some(node) } else { link };
        if style.display == Display::None {
            return Vec::new();
        }
        if style.display == Display::Contents {
            let mut out = Vec::new();
            for &child in &dom.nodes[node].children {
                out.extend(self.node(child, link));
            }
            return out;
        }
        let blockish = style.float != Float::None || style.is_out_of_flow();
        match tag.as_str() {
            "br" => {
                return alloc::vec![self.make(BoxKind::Break, Some(node), style, link)];
            }
            "img" => {
                let id = self.make(BoxKind::Image, Some(node), style, link);
                self.boxes[id].src = Some(self.image_source(node));
                return alloc::vec![id];
            }
            "input" => {
                let kind = dom.attr(node, "type").unwrap_or("text").to_ascii_lowercase();
                if kind == "hidden" {
                    return Vec::new();
                }
                if kind == "image" {
                    let id = self.make(BoxKind::Image, Some(node), style, link);
                    self.boxes[id].src = Some(self.image_source(node));
                    return alloc::vec![id];
                }
                return alloc::vec![self.make(BoxKind::Control, Some(node), style, link)];
            }
            "select" | "textarea" => return alloc::vec![self.make(BoxKind::Control, Some(node), style, link)],
            "iframe" | "video" | "audio" | "canvas" | "object" | "embed" | "svg" | "progress" | "meter" => {
                if tag == "audio" && !dom.has_attr(node, "controls") {
                    return Vec::new();
                }
                let id = self.make(BoxKind::Placeholder, Some(node), style, link);
                if tag == "video" {
                    if let Some(poster) = dom.attr(node, "poster").filter(|p| !p.is_empty()) {
                        self.boxes[id].src = Some(crate::url::resolve(self.input.base, poster));
                    }
                }
                return alloc::vec![id];
            }
            _ => {}
        }
        let Some(mut kind) = kind_of(style.display) else { return Vec::new() };
        let mut kids: Vec<BoxId> = Vec::new();
        let pseudo = self.input.styles.pseudo.get(&node).cloned();
        if let Some(before) = pseudo.as_ref().and_then(|p| p.before.clone()) {
            kids.extend(self.pseudo_box(node, before, link));
        }
        if style.display == Display::ListItem && style.list_inside && style.list_style != ListStyle::None {
            if let Some(marker) = self.list_marker(node, &style, link) {
                kids.push(marker);
            }
        }
        for &child in &dom.nodes[node].children {
            kids.extend(self.node(child, link));
        }
        if let Some(after) = pseudo.as_ref().and_then(|p| p.after.clone()) {
            kids.extend(self.pseudo_box(node, after, link));
        }
        // An inline element with block-level content inside behaves as a block.
        if kind == BoxKind::Inline && kids.iter().any(|&k| self.is_block_like(k)) {
            kind = BoxKind::Block;
        }
        let _ = blockish;
        let id = self.make(kind, Some(node), style.clone(), link);
        let kids = self.fix_children(kind, &style, kids, link);
        self.boxes[id].children = kids;
        alloc::vec![id]
    }

    fn is_block_like(&self, id: BoxId) -> bool {
        let b = &self.boxes[id];
        !b.kind.is_inline_level() && !b.style.is_out_of_flow() && b.style.float == Float::None
    }

    fn list_marker(&mut self, node: NodeId, style: &Style, link: Option<NodeId>) -> Option<BoxId> {
        let index = self.list_index(node);
        let text = match marker_text(style.list_style, index) {
            Some(t) => t,
            None => match style.list_style {
                ListStyle::Disc => "\u{2022}".to_string(),
                ListStyle::Circle => "\u{25e6}".to_string(),
                _ => "\u{25aa}".to_string(),
            },
        };
        let mut marker_style = style.inherit();
        marker_style.display = Display::Inline;
        let id = self.make(BoxKind::Text, None, Rc::new(marker_style), link);
        self.boxes[id].text = Some(alloc::format!("{text} "));
        self.boxes[id].marker = true;
        Some(id)
    }

    /// The 1-based number of a list item among its siblings, honouring `start`, `value` and `reversed`.
    pub(super) fn list_index(&self, node: NodeId) -> i32 {
        list_index(self.input, node)
    }

    fn pseudo_box(&mut self, node: NodeId, style: Rc<Style>, link: Option<NodeId>) -> Vec<BoxId> {
        if style.display == Display::None {
            return Vec::new();
        }
        let raw = style.content.clone().unwrap_or_else(|| Rc::from(""));
        let text = content_text(&raw, self.input, node);
        let Some(kind) = kind_of(style.display).or(Some(BoxKind::Inline)) else { return Vec::new() };
        let id = self.make(kind, None, style.clone(), link);
        self.boxes[id].anonymous = true;
        if !text.is_empty() {
            let mut text_style = style.inherit();
            text_style.display = Display::Inline;
            let t = self.make(BoxKind::Text, None, Rc::new(text_style), link);
            self.boxes[t].text = Some(text);
            self.boxes[id].children = alloc::vec![t];
        }
        alloc::vec![id]
    }

    /// Wraps children as the container kind requires.
    fn fix_children(&mut self, kind: BoxKind, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        match kind {
            BoxKind::Table | BoxKind::InlineTable => self.fix_table(style, kids, link),
            BoxKind::RowGroup => self.fix_row_group(style, kids, link),
            BoxKind::Row => self.fix_row(style, kids, link),
            BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid => self.fix_items(style, kids, link),
            BoxKind::Inline => kids,
            _ => self.fix_block(style, kids, link),
        }
    }

    /// A block container holds either block-level children or inline content. Mixed content puts
    /// each run of inline content in an anonymous block.
    fn fix_block(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        let any_block = kids.iter().any(|&k| self.is_block_like(k));
        if !any_block {
            return kids;
        }
        let mut out = Vec::new();
        let mut run: Vec<BoxId> = Vec::new();
        for kid in kids {
            if self.is_block_like(kid) {
                self.flush_run(style, &mut run, &mut out, link);
                out.push(kid);
            } else if self.boxes[kid].style.is_out_of_flow() || self.boxes[kid].style.float != Float::None {
                if run.is_empty() {
                    out.push(kid);
                } else {
                    run.push(kid);
                }
            } else {
                run.push(kid);
            }
        }
        self.flush_run(style, &mut run, &mut out, link);
        out
    }

    fn flush_run(&mut self, style: &Style, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>, link: Option<NodeId>) {
        if run.is_empty() {
            return;
        }
        let input = self.input;
        let has_content = run.iter().any(|&k| {
            let b = &self.boxes[k];
            !is_whitespace_text(b, input) && !(b.kind == BoxKind::Text && b.text.is_none() && b.node.is_none())
        });
        let taken = core::mem::take(run);
        if has_content {
            let wrapper = self.anonymous_block(style, taken, link);
            out.push(wrapper);
        } else {
            // Whitespace between blocks disappears; floats and positioned boxes in the run survive.
            out.extend(taken.into_iter().filter(|&k| !is_whitespace_text(&self.boxes[k], input)));
        }
    }

    /// Flex and grid items are blockified; text runs become anonymous items.
    fn fix_items(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut text_run: Vec<BoxId> = Vec::new();
        for kid in kids {
            let kind = self.boxes[kid].kind;
            if kind == BoxKind::Text {
                text_run.push(kid);
                continue;
            }
            self.flush_text_item(style, &mut text_run, &mut out, link);
            if self.boxes[kid].style.is_out_of_flow() {
                out.push(kid);
                continue;
            }
            match kind {
                BoxKind::Inline | BoxKind::InlineBlock => {
                    if kind == BoxKind::Inline {
                        let b = &mut self.boxes[kid];
                        b.kind = BoxKind::Block;
                    } else {
                        self.boxes[kid].kind = BoxKind::Block;
                    }
                    out.push(kid);
                }
                BoxKind::InlineFlex => {
                    self.boxes[kid].kind = BoxKind::Flex;
                    out.push(kid);
                }
                BoxKind::InlineGrid => {
                    self.boxes[kid].kind = BoxKind::Grid;
                    out.push(kid);
                }
                BoxKind::InlineTable => {
                    self.boxes[kid].kind = BoxKind::Table;
                    out.push(kid);
                }
                BoxKind::Break => {}
                BoxKind::Image | BoxKind::Control | BoxKind::Placeholder => {
                    let wrapper = self.anonymous_block(style, alloc::vec![kid], link);
                    out.push(wrapper);
                }
                _ => out.push(kid),
            }
        }
        self.flush_text_item(style, &mut text_run, &mut out, link);
        out
    }

    fn flush_text_item(&mut self, style: &Style, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>, link: Option<NodeId>) {
        if run.is_empty() {
            return;
        }
        let input = self.input;
        let taken = core::mem::take(run);
        if taken.iter().all(|&k| is_whitespace_text(&self.boxes[k], input)) {
            return;
        }
        out.push(self.anonymous_block(style, taken, link));
    }

    fn wrap_cell(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> BoxId {
        let mut cell_style = style.inherit();
        cell_style.display = Display::TableCell;
        let id = self.make(BoxKind::Cell, None, Rc::new(cell_style), link);
        self.boxes[id].anonymous = true;
        self.boxes[id].children = self.fix_block(style, kids, link);
        id
    }

    fn wrap_row(&mut self, style: &Style, cells: Vec<BoxId>, link: Option<NodeId>) -> BoxId {
        let mut row_style = style.inherit();
        row_style.display = Display::TableRow;
        let id = self.make(BoxKind::Row, None, Rc::new(row_style), link);
        self.boxes[id].anonymous = true;
        self.boxes[id].children = cells;
        id
    }

    fn fix_row(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut loose: Vec<BoxId> = Vec::new();
        let input = self.input;
        for kid in kids {
            if self.boxes[kid].kind == BoxKind::Cell {
                if loose.iter().any(|&k| !is_whitespace_text(&self.boxes[k], input)) {
                    let cell = self.wrap_cell(style, core::mem::take(&mut loose), link);
                    out.push(cell);
                }
                loose.clear();
                out.push(kid);
            } else {
                loose.push(kid);
            }
        }
        if loose.iter().any(|&k| !is_whitespace_text(&self.boxes[k], input)) {
            let cell = self.wrap_cell(style, loose, link);
            out.push(cell);
        }
        out
    }

    fn fix_row_group(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut loose: Vec<BoxId> = Vec::new();
        let input = self.input;
        for kid in kids {
            if self.boxes[kid].kind == BoxKind::Row {
                self.flush_loose_row(style, &mut loose, &mut out, link);
                out.push(kid);
            } else if self.boxes[kid].kind == BoxKind::Cell || !self.boxes[kid].kind.is_table_part() {
                if !(loose.is_empty() && is_whitespace_text(&self.boxes[kid], input)) {
                    loose.push(kid);
                }
            }
        }
        self.flush_loose_row(style, &mut loose, &mut out, link);
        out
    }

    fn flush_loose_row(&mut self, style: &Style, loose: &mut Vec<BoxId>, out: &mut Vec<BoxId>, link: Option<NodeId>) {
        let input = self.input;
        if loose.iter().all(|&k| is_whitespace_text(&self.boxes[k], input)) {
            loose.clear();
            return;
        }
        let kids = core::mem::take(loose);
        let cells = self.fix_row(style, kids, link);
        let row = self.wrap_row(style, cells, link);
        out.push(row);
    }

    fn fix_table(&mut self, style: &Style, kids: Vec<BoxId>, link: Option<NodeId>) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut loose: Vec<BoxId> = Vec::new();
        let input = self.input;
        for kid in kids {
            match self.boxes[kid].kind {
                BoxKind::RowGroup | BoxKind::Row | BoxKind::Caption => {
                    self.flush_loose_row(style, &mut loose, &mut out, link);
                    out.push(kid);
                }
                _ => {
                    if !(loose.is_empty() && is_whitespace_text(&self.boxes[kid], input)) {
                        loose.push(kid);
                    }
                }
            }
        }
        self.flush_loose_row(style, &mut loose, &mut out, link);
        out
    }
}

/// The 1-based number of a list item among its siblings.
pub(super) fn list_index(input: &Input, node: NodeId) -> i32 {
    let dom = input.dom;
    let Some(parent) = dom.nodes[node].parent else { return 1 };
    let reversed = dom.has_attr(parent, "reversed");
    let items: Vec<NodeId> = dom.nodes[parent].children.iter().copied().filter(|&c| dom.tag(c) == Some("li")).collect();
    let count = items.len() as i32;
    let start = dom.attr(parent, "start").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(if reversed { count } else { 1 });
    let mut value = start;
    for &item in &items {
        if let Some(v) = dom.attr(item, "value").and_then(|v| v.trim().parse::<i32>().ok()) {
            value = v;
        }
        if item == node {
            return value;
        }
        value += if reversed { -1 } else { 1 };
    }
    value
}

#[allow(dead_code)]
pub(super) fn positioned(style: &Style) -> bool {
    style.position != Position::Static
}
