//! The cascade: turns stylesheets, presentational attributes and `style=""` into one computed
//! `Style` per DOM node. Styles are reference counted and shared: a node that matches no rule
//! reuses its parent's inherited style instead of allocating its own.

use crate::css::{self, parse_declarations, Declaration, MatchCx, Matched, PseudoElement, RuleIndex, Stylesheet};
use crate::dom::{Dom, NodeId, NodeKind, ROOT};
pub use crate::values::{Color, Gradient, GradientKind, Length, Shadow, CURRENT};
use crate::values::{self, parse_color, parse_length, split_commas, tokens, Env, Vars};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Display {
    None,
    Contents,
    Block,
    Inline,
    InlineBlock,
    ListItem,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    TableRowGroup,
    TableRow,
    TableCell,
    TableCaption,
    TableColumn,
}

impl Display {
    pub fn is_inline_level(self) -> bool {
        matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable)
    }

    /// The block-level counterpart used for floats, absolutely positioned boxes and flex/grid items.
    pub fn blockify(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            other => other,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Float {
    None,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WhiteSpace {
    Normal,
    Pre,
    NoWrap,
    PreWrap,
    PreLine,
}

impl WhiteSpace {
    /// Spaces and newlines are kept (`pre`, `pre-wrap`).
    pub fn keeps_spaces(self) -> bool {
        matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap)
    }
    pub fn wraps(self) -> bool {
        matches!(self, WhiteSpace::Normal | WhiteSpace::PreWrap | WhiteSpace::PreLine)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ListStyle {
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    None,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transform {
    None,
    Upper,
    Lower,
    Capitalize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    Normal,
    Factor(f32),
    Px(f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum VAlign {
    Baseline,
    Sub,
    Super,
    Top,
    TextTop,
    Middle,
    Bottom,
    TextBottom,
    Offset(f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FlexDir {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

/// A flex or grid alignment keyword.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    Auto,
    Normal,
    Start,
    End,
    Center,
    Stretch,
    Baseline,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TrackSize {
    Auto,
    Length(Length),
    Fr(f32),
    MinContent,
    MaxContent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Track {
    pub min: TrackSize,
    pub max: TrackSize,
}

/// `grid-template-columns` or `-rows`: fixed tracks, with one optional `repeat(auto-fill|auto-fit, ...)`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TrackList {
    pub before: Vec<Track>,
    /// `(auto-fit, pattern)` when the list has an auto repeat.
    pub repeat: Option<(bool, Vec<Track>)>,
    pub after: Vec<Track>,
}

impl TrackList {
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.repeat.is_none() && self.after.is_empty()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct GridStyle {
    pub columns: TrackList,
    pub rows: TrackList,
    pub areas: Vec<Vec<String>>,
    pub auto_columns: Track,
    pub auto_rows: Track,
    pub dense: bool,
    pub column_flow: bool,
}

impl Default for GridStyle {
    fn default() -> GridStyle {
        let auto = Track { min: TrackSize::Auto, max: TrackSize::Auto };
        GridStyle { columns: TrackList::default(), rows: TrackList::default(), areas: Vec::new(), auto_columns: auto, auto_rows: auto, dense: false, column_flow: false }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum GridLine {
    Auto,
    Line(i32),
    Span(u32),
    Name(String),
}

#[derive(Clone, PartialEq, Debug)]
pub enum BgImage {
    /// An address as written in the stylesheet, already resolved against the sheet's own URL when
    /// the page was loaded through `Page::set_base`.
    Url(String),
    Gradient(Gradient),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    Explicit(Length, Length),
}

#[derive(Clone, PartialEq, Debug)]
pub struct BgLayer {
    pub image: BgImage,
    pub repeat_x: bool,
    pub repeat_y: bool,
    pub size: BgSize,
    /// Position of the image in the box: a percentage (0 = start, 100 = end) or pixels.
    pub pos_x: Length,
    pub pos_y: Length,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Outline {
    pub width: f32,
    pub color: Color,
    pub offset: f32,
}

#[derive(Clone, Debug)]
pub struct Style {
    pub display: Display,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub z_index: Option<i32>,
    /// Top, right, bottom, left offsets of positioned boxes.
    pub inset: [Length; 4],
    pub border_box: bool,
    pub width: Length,
    pub height: Length,
    pub min_width: Length,
    pub max_width: Length,
    pub min_height: Length,
    pub max_height: Length,
    pub aspect_ratio: Option<f32>,
    /// Top, right, bottom, left.
    pub margin: [Length; 4],
    pub padding: [Length; 4],
    pub border: [f32; 4],
    /// `CURRENT` until resolved against `color`.
    pub border_color: [Color; 4],
    pub border_style: [BorderStyle; 4],
    /// Top-left, top-right, bottom-right, bottom-left.
    pub radius: [Length; 4],

    pub color: Color,
    pub background: Color,
    pub bg_layers: Rc<Vec<BgLayer>>,
    pub opacity: u8,
    pub visible: bool,
    pub shadows: Rc<Vec<Shadow>>,
    pub outline: Option<Outline>,
    pub translate: (Length, Length),

    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub serif: bool,
    pub underline: bool,
    pub strike: bool,
    pub overline: bool,
    pub decoration_color: Color,
    pub align: Align,
    pub line_height: LineHeight,
    pub text_indent: Length,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub white_space: WhiteSpace,
    pub break_words: bool,
    pub ellipsis: bool,
    pub transform: Transform,
    pub vertical_align: VAlign,
    pub list_style: ListStyle,
    pub list_inside: bool,
    pub line_clamp: u32,

    pub flex_direction: FlexDir,
    pub flex_wrap: FlexWrap,
    pub justify_content: Place,
    pub align_items: Place,
    pub align_content: Place,
    pub align_self: Place,
    pub justify_items: Place,
    pub justify_self: Place,
    pub order: i32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub row_gap: Length,
    pub column_gap: Length,
    pub grid: Option<Rc<GridStyle>>,
    pub grid_column: (GridLine, GridLine),
    pub grid_row: (GridLine, GridLine),
    pub grid_area: Option<Rc<str>>,

    pub border_collapse: bool,
    pub border_spacing: (f32, f32),
    pub table_fixed: bool,

    pub object_fit: ObjectFit,
    /// The raw `content` value of a generated box.
    pub content: Option<Rc<str>>,
    pub animation: Option<Rc<str>>,
    pub vars: Rc<Vars>,
    pub pointer_events: bool,
    pub clickable: bool,
}

impl Style {
    pub fn root() -> Style {
        let zero = Length::Px(0.0);
        Style {
            display: Display::Block,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            z_index: None,
            inset: [Length::Auto; 4],
            border_box: false,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            aspect_ratio: None,
            margin: [zero; 4],
            padding: [zero; 4],
            border: [0.0; 4],
            border_color: [CURRENT; 4],
            border_style: [BorderStyle::None; 4],
            radius: [zero; 4],
            color: 0xff00_0000,
            background: 0,
            bg_layers: Rc::new(Vec::new()),
            opacity: 255,
            visible: true,
            shadows: Rc::new(Vec::new()),
            outline: None,
            translate: (zero, zero),
            font_size: 16.0,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
            underline: false,
            strike: false,
            overline: false,
            decoration_color: CURRENT,
            align: Align::Left,
            line_height: LineHeight::Normal,
            text_indent: zero,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            white_space: WhiteSpace::Normal,
            break_words: false,
            ellipsis: false,
            transform: Transform::None,
            vertical_align: VAlign::Baseline,
            list_style: ListStyle::Disc,
            list_inside: false,
            line_clamp: 0,
            flex_direction: FlexDir::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: Place::Normal,
            align_items: Place::Normal,
            align_content: Place::Normal,
            align_self: Place::Auto,
            justify_items: Place::Normal,
            justify_self: Place::Auto,
            order: 0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            row_gap: zero,
            column_gap: zero,
            grid: None,
            grid_column: (GridLine::Auto, GridLine::Auto),
            grid_row: (GridLine::Auto, GridLine::Auto),
            grid_area: None,
            border_collapse: false,
            border_spacing: (2.0, 2.0),
            table_fixed: false,
            object_fit: ObjectFit::Fill,
            content: None,
            animation: None,
            vars: Rc::new(Vars::new()),
            pointer_events: true,
            clickable: false,
        }
    }

    /// What a child starts from: inherited properties kept, the rest reset.
    pub fn inherit(&self) -> Style {
        let initial = Style::root();
        Style {
            display: Display::Inline,
            color: self.color,
            visible: self.visible,
            font_size: self.font_size,
            bold: self.bold,
            italic: self.italic,
            mono: self.mono,
            serif: self.serif,
            underline: self.underline,
            strike: self.strike,
            overline: self.overline,
            decoration_color: self.decoration_color,
            align: self.align,
            line_height: self.line_height,
            text_indent: self.text_indent,
            letter_spacing: self.letter_spacing,
            word_spacing: self.word_spacing,
            white_space: self.white_space,
            break_words: self.break_words,
            transform: self.transform,
            list_style: self.list_style,
            list_inside: self.list_inside,
            border_collapse: self.border_collapse,
            border_spacing: self.border_spacing,
            vars: self.vars.clone(),
            pointer_events: self.pointer_events,
            clickable: self.clickable,
            ..initial
        }
    }

    pub fn is_clipped(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }

    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }

    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }
}

pub const UA_CSS: &str = "
html, body { display: block }
body { margin: 8px }
head, script, style, title, meta, link, base, template, noscript, area, datalist, [hidden], input[type=hidden], source, track, param, dialog:not([open]) { display: none }
p, div, section, article, aside, nav, header, footer, main, address, figure, figcaption, form, fieldset, details, summary, center, hgroup, dl, dd, dt, menu, dir, blockquote, pre, hr, ul, ol, h1, h2, h3, h4, h5, h6, legend, optgroup, caption, search { display: block }
p { margin: 1em 0 }
h1 { font-size: 2em; margin: .67em 0; font-weight: bold }
h2 { font-size: 1.5em; margin: .83em 0; font-weight: bold }
h3 { font-size: 1.17em; margin: 1em 0; font-weight: bold }
h4 { margin: 1.33em 0; font-weight: bold }
h5 { font-size: .83em; margin: 1.67em 0; font-weight: bold }
h6 { font-size: .67em; margin: 2.33em 0; font-weight: bold }
center { text-align: center }
ul, ol, dir, menu { margin: 1em 0; padding-left: 40px }
ul { list-style-type: disc }
ol { list-style-type: decimal }
ul ul, ol ul, ul ol, ol ol { margin: 0 }
ul ul, ol ul { list-style-type: circle }
ul ul ul, ol ul ul, ul ol ul, ol ol ul { list-style-type: square }
li { display: list-item }
dl { margin: 1em 0 }
dd { margin-left: 40px }
blockquote { margin: 1em 40px }
figure { margin: 1em 40px }
pre { white-space: pre; margin: 1em 0 }
hr { margin: 8px auto; border: 1px inset #9a9a9a; border-style: solid; border-width: 1px 0 0 0; height: 0; overflow: hidden }
b, strong, th { font-weight: bold }
pre, code, kbd, samp, tt, listing, xmp, plaintext { font-family: monospace }
i, em, cite, var, dfn, address { font-style: italic }
u, ins { text-decoration: underline }
s, strike, del { text-decoration: line-through }
a[href] { color: #0000ee; text-decoration: underline }
small { font-size: .83em }
big { font-size: 1.17em }
sub, sup { font-size: .83em }
sub { vertical-align: sub }
sup { vertical-align: super }
mark { background: #ffff00; color: #000 }
abbr[title] { text-decoration: underline dotted }
table { display: table; text-align: left; border-spacing: 2px; border-collapse: separate }
caption { display: table-caption; text-align: center }
thead, tbody, tfoot { display: table-row-group; vertical-align: middle }
tr { display: table-row; vertical-align: inherit }
td, th { display: table-cell; padding: 1px; vertical-align: inherit }
th { text-align: center }
col, colgroup { display: table-column }
img { display: inline-block }
iframe, video, audio, canvas, object, embed { display: inline-block }
svg { display: inline-block }
button, input, select, textarea { display: inline-block; border: 2px solid #767676; padding: 1px 6px; background: #efefef; color: #000; font-size: 13.333px }
input[type=text], input[type=password], input[type=search], input[type=email], input[type=url], input[type=tel], input[type=number], input:not([type]), textarea { background: #fff; border: 2px inset #767676; padding: 1px 2px }
input[type=checkbox], input[type=radio] { background: transparent; border: 0; padding: 0; margin: 3px 3px 3px 4px }
input[type=image] { border: 0; padding: 0; background: transparent }
button, input[type=submit], input[type=button], input[type=reset] { text-align: center }
fieldset { margin: 0 2px; padding: .35em .75em .625em; border: 2px groove #c0c0c0 }
legend { padding: 0 2px }
details > summary { display: list-item }
progress, meter { display: inline-block; width: 160px; height: 16px; background: #e6e6e6 }
";

// ---- presentational attributes -------------------------------------------------------------------

fn ancestor(dom: &Dom, node: NodeId, tag: &str) -> Option<NodeId> {
    let mut up = dom.nodes[node].parent;
    while let Some(id) = up {
        if dom.tag(id) == Some(tag) {
            return Some(id);
        }
        up = dom.nodes[id].parent;
    }
    None
}

/// Attributes that old HTML uses instead of CSS, expressed as the CSS they stand for.
fn presentational(dom: &Dom, node: NodeId) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut add = |name: &str, value: String| out.push(Declaration { name: name.to_string(), value, important: false });
    let tag = dom.tag(node).unwrap_or("");
    let size = |value: &str| -> String {
        let value = value.trim();
        if value.ends_with('%') || value.ends_with("px") { value.to_string() } else { format!("{value}px") }
    };
    if let Some(color) = dom.attr(node, "bgcolor") {
        add("background-color", color.to_string());
    }
    if tag == "body" {
        if let Some(color) = dom.attr(node, "text") {
            add("color", color.to_string());
        }
        if let Some(color) = dom.attr(node, "link") {
            add("--link-color", color.to_string());
        }
        for (attr, side) in [("topmargin", "margin-top"), ("leftmargin", "margin-left"), ("marginheight", "margin-top"), ("marginwidth", "margin-left")] {
            if let Some(v) = dom.attr(node, attr) {
                add(side, size(v));
            }
        }
    }
    if tag == "font" {
        if let Some(color) = dom.attr(node, "color") {
            add("color", color.to_string());
        }
        if let Some(face) = dom.attr(node, "face") {
            add("font-family", face.to_string());
        }
        if let Some(sz) = dom.attr(node, "size") {
            let value = match sz.trim() {
                "1" => "x-small", "2" => "small", "3" => "medium", "4" => "large", "5" => "x-large", "6" => "xx-large", "7" => "xxx-large",
                other if other.starts_with('+') => "larger",
                other if other.starts_with('-') => "smaller",
                _ => "medium",
            };
            add("font-size", value.to_string());
        }
    }
    if matches!(tag, "table" | "td" | "th" | "img" | "col" | "hr" | "iframe" | "canvas" | "video" | "svg" | "embed" | "object" | "input") {
        if let Some(width) = dom.attr(node, "width").filter(|w| !w.trim().is_empty()) {
            if tag != "input" || dom.attr(node, "type").is_some_and(|t| t.eq_ignore_ascii_case("image")) {
                add("width", size(width));
            }
        }
    }
    if matches!(tag, "table" | "td" | "th" | "img" | "tr" | "iframe" | "canvas" | "video" | "svg" | "embed" | "object") {
        if let Some(height) = dom.attr(node, "height").filter(|h| !h.trim().is_empty()) {
            add("height", size(height));
        }
    }
    if let Some(align) = dom.attr(node, "align") {
        match (tag, align.to_ascii_lowercase().as_str()) {
            ("table", "center") => {
                add("margin-left", "auto".into());
                add("margin-right", "auto".into());
            }
            ("table" | "img" | "iframe" | "object" | "embed", a @ ("left" | "right")) => add("float", a.to_string()),
            ("img", "center") => {}
            ("img", a @ ("top" | "middle" | "bottom")) => add("vertical-align", a.to_string()),
            (_, a @ ("left" | "right" | "center" | "justify")) if tag != "img" => add("text-align", a.to_string()),
            _ => {}
        }
    }
    if let Some(valign) = dom.attr(node, "valign") {
        if matches!(tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot") {
            add("vertical-align", valign.to_ascii_lowercase());
        }
    }
    if tag == "img" {
        if let Some(space) = dom.attr(node, "hspace") {
            add("margin-left", size(space));
            add("margin-right", size(space));
        }
        if let Some(space) = dom.attr(node, "vspace") {
            add("margin-top", size(space));
            add("margin-bottom", size(space));
        }
        if let Some(border) = dom.attr(node, "border").filter(|b| !b.trim().is_empty()) {
            add("border", format!("{} solid", size(border)));
        }
    }
    if tag == "td" || tag == "th" {
        if let Some(table) = ancestor(dom, node, "table") {
            if let Some(pad) = dom.attr(table, "cellpadding") {
                add("padding", size(pad));
            }
            if dom.attr(table, "border").is_some_and(|b| b.trim() != "0" && !b.trim().is_empty()) {
                add("border", "1px solid #808080".into());
            }
        }
        if dom.has_attr(node, "nowrap") {
            add("white-space", "nowrap".into());
        }
    }
    if tag == "table" {
        if dom.attr(node, "border").is_some_and(|b| b.trim() != "0" && !b.trim().is_empty()) {
            add("border", "1px solid #808080".into());
        }
        if let Some(spacing) = dom.attr(node, "cellspacing") {
            add("border-spacing", size(spacing));
        }
    }
    if tag == "hr" {
        if dom.has_attr(node, "noshade") {
            add("border-style", "solid".into());
        }
        if let Some(color) = dom.attr(node, "color") {
            add("border-color", color.to_string());
            add("background-color", color.to_string());
        }
    }
    if matches!(tag, "ul" | "ol" | "li") {
        if let Some(kind) = dom.attr(node, "type") {
            let value = match kind {
                "1" => "decimal", "a" => "lower-alpha", "A" => "upper-alpha", "i" => "lower-roman", "I" => "upper-roman",
                "disc" | "circle" | "square" => kind,
                _ => "",
            };
            if !value.is_empty() {
                add("list-style-type", value.to_string());
            }
        }
    }
    if tag == "br" {
        if let Some(clear) = dom.attr(node, "clear") {
            add("clear", match clear.to_ascii_lowercase().as_str() { "all" | "both" => "both", "left" => "left", "right" => "right", _ => "none" }.to_string());
        }
    }
    if matches!(tag, "input" | "textarea") {
        if let Some(size_attr) = dom.attr(node, "size").and_then(|s| s.trim().parse::<f32>().ok()) {
            if tag == "input" {
                add("--size", format!("{size_attr}"));
            }
        }
    }
    out
}

// ---- values ---------------------------------------------------------------------------------------

fn font_keyword(value: &str, parent: f32) -> Option<f32> {
    Some(match value {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => parent / 1.2,
        "larger" => parent * 1.2,
        _ => return None,
    })
}

fn parse_font_size(value: &str, env: &Env) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(size) = font_keyword(&value, env.parent_font_size) {
        return Some(size);
    }
    let env = Env { font_size: env.parent_font_size, ..*env };
    match parse_length(&value, &env)? {
        Length::Px(px) => Some(px),
        Length::Percent(p) => Some(env.parent_font_size * p / 100.0),
        Length::Calc { pct, px } => Some(env.parent_font_size * pct / 100.0 + px),
        _ => None,
    }
}

fn box_values(value: &str, env: &Env) -> Option<[Length; 4]> {
    let list: Vec<Length> = tokens(value).iter().map(|t| parse_length(t, env)).collect::<Option<Vec<_>>>()?;
    Some(match list.len() {
        1 => [list[0]; 4],
        2 => [list[0], list[1], list[0], list[1]],
        3 => [list[0], list[1], list[2], list[1]],
        4 => [list[0], list[1], list[2], list[3]],
        _ => return None,
    })
}

fn border_width(token: &str, env: &Env) -> Option<f32> {
    match token {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => match parse_length(token, env)? {
            Length::Px(px) => Some(px.max(0.0)),
            _ => None,
        },
    }
}

fn border_style_of(token: &str) -> Option<BorderStyle> {
    Some(match token {
        "none" | "hidden" => BorderStyle::None,
        "solid" | "groove" | "ridge" | "inset" | "outset" => BorderStyle::Solid,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "double" => BorderStyle::Double,
        _ => return None,
    })
}

fn side_of(name: &str) -> usize {
    if name.contains("top") || name.contains("block-start") {
        0
    } else if name.contains("right") || name.contains("inline-end") {
        1
    } else if name.contains("bottom") || name.contains("block-end") {
        2
    } else {
        3
    }
}

fn place_of(token: &str) -> Option<Place> {
    Some(match token {
        "auto" => Place::Auto,
        "normal" | "legacy" => Place::Normal,
        "start" | "flex-start" | "self-start" | "left" | "baseline-start" => Place::Start,
        "end" | "flex-end" | "self-end" | "right" => Place::End,
        "center" => Place::Center,
        "stretch" => Place::Stretch,
        "baseline" | "first baseline" | "last baseline" => Place::Baseline,
        "space-between" => Place::SpaceBetween,
        "space-around" => Place::SpaceAround,
        "space-evenly" => Place::SpaceEvenly,
        _ => return None,
    })
}

fn family_kind(value: &str) -> (bool, bool) {
    for family in split_commas(value) {
        let f = family.trim().trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
        if f.contains("mono") || f.contains("courier") || f.contains("consolas") || f.contains("menlo") || f == "monaco" || f.contains("lucida console") {
            return (true, false);
        }
        if f == "serif" || f.contains("georgia") || f.contains("times") || f.contains("garamond") || f.contains("palatino") || f.contains("cambria") || f.contains("book antiqua") || f == "ui-serif" || f.contains("charter") {
            return (false, true);
        }
        if matches!(f.as_str(), "sans-serif" | "system-ui" | "-apple-system" | "ui-sans-serif" | "arial" | "helvetica" | "verdana" | "tahoma" | "segoe ui" | "roboto" | "inter" | "blinkmacsystemfont" | "helvetica neue" | "trebuchet ms" | "open sans" | "lato" | "cursive" | "fantasy" | "ui-rounded") {
            return (false, false);
        }
    }
    (false, false)
}

fn parse_track(token: &str, env: &Env) -> Option<Track> {
    let lower = token.trim().to_ascii_lowercase();
    let size = |t: &str| -> Option<TrackSize> {
        let t = t.trim();
        if t == "auto" {
            return Some(TrackSize::Auto);
        }
        if t == "min-content" {
            return Some(TrackSize::MinContent);
        }
        if t == "max-content" {
            return Some(TrackSize::MaxContent);
        }
        if let Some(fr) = t.strip_suffix("fr") {
            return fr.trim().parse::<f32>().ok().map(TrackSize::Fr);
        }
        match parse_length(t, env)? {
            Length::Auto => Some(TrackSize::Auto),
            l => Some(TrackSize::Length(l)),
        }
    };
    if let Some(args) = values::function_args(&lower, "minmax") {
        let parts = split_commas(args);
        if parts.len() != 2 {
            return None;
        }
        return Some(Track { min: size(parts[0])?, max: size(parts[1])? });
    }
    if let Some(args) = values::function_args(&lower, "fit-content") {
        return Some(Track { min: TrackSize::Auto, max: size(args)? });
    }
    let s = size(&lower)?;
    Some(match s {
        TrackSize::Fr(_) => Track { min: TrackSize::Auto, max: s },
        other => Track { min: other, max: other },
    })
}

fn parse_track_list(value: &str, env: &Env) -> Option<TrackList> {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "none" {
        return Some(TrackList::default());
    }
    let mut list = TrackList::default();
    for token in tokens(&lower) {
        if token.starts_with('[') {
            continue;
        }
        if let Some(args) = values::function_args(token, "repeat") {
            let parts = split_commas(args);
            if parts.len() != 2 {
                return None;
            }
            let pattern: Vec<Track> = tokens(parts[1]).into_iter().filter(|t| !t.starts_with('[')).map(|t| parse_track(t, env)).collect::<Option<Vec<_>>>()?;
            match parts[0].trim() {
                "auto-fill" | "auto-fit" => list.repeat = Some((parts[0].trim() == "auto-fit", pattern)),
                count => {
                    let n = count.parse::<usize>().ok()?.min(256);
                    for _ in 0..n {
                        let target = if list.repeat.is_some() { &mut list.after } else { &mut list.before };
                        target.extend(pattern.iter().copied());
                    }
                }
            }
            continue;
        }
        let track = parse_track(token, env)?;
        if list.repeat.is_some() { list.after.push(track) } else { list.before.push(track) }
    }
    Some(list)
}

fn parse_areas(value: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find(|c| c == '"' || c == '\'') {
        let quote = rest.as_bytes()[start] as char;
        let Some(end) = rest[start + 1..].find(quote) else { break };
        rows.push(rest[start + 1..start + 1 + end].split_whitespace().map(str::to_string).collect());
        rest = &rest[start + end + 2..];
    }
    rows
}

fn parse_grid_line(text: &str) -> GridLine {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() || text == "auto" {
        return GridLine::Auto;
    }
    if let Some(n) = text.strip_prefix("span") {
        return GridLine::Span(n.trim().parse().unwrap_or(1));
    }
    match text.parse::<i32>() {
        Ok(n) => GridLine::Line(n),
        Err(_) => GridLine::Name(text),
    }
}

fn parse_grid_pair(value: &str) -> (GridLine, GridLine) {
    match value.split_once('/') {
        Some((a, b)) => (parse_grid_line(a), parse_grid_line(b)),
        None => {
            let start = parse_grid_line(value);
            let end = match &start {
                GridLine::Name(_) => start.clone(),
                _ => GridLine::Auto,
            };
            (start, end)
        }
    }
}

fn position_keyword(word: &str) -> Option<Length> {
    Some(match word {
        "left" | "top" => Length::Percent(0.0),
        "center" => Length::Percent(50.0),
        "right" | "bottom" => Length::Percent(100.0),
        _ => return None,
    })
}

fn parse_bg_position(words: &[&str], env: &Env) -> Option<(Length, Length)> {
    let one = |w: &str| position_keyword(w).or_else(|| parse_length(w, env));
    match words {
        [] => None,
        [a] => match *a {
            "top" | "bottom" => Some((Length::Percent(50.0), one(a)?)),
            _ => Some((one(a)?, Length::Percent(50.0))),
        },
        [a, b, ..] => {
            let vertical_first = matches!(*a, "top" | "bottom") || matches!(*b, "left" | "right");
            if vertical_first {
                Some((one(b)?, one(a)?))
            } else {
                Some((one(a)?, one(b)?))
            }
        }
    }
}

fn parse_bg_size(value: &str, env: &Env) -> Option<BgSize> {
    let words = tokens(value.trim());
    Some(match words.as_slice() {
        ["cover"] => BgSize::Cover,
        ["contain"] => BgSize::Contain,
        ["auto"] | ["auto", "auto"] => BgSize::Auto,
        [w] => BgSize::Explicit(parse_length(w, env)?, Length::Auto),
        [w, h] => BgSize::Explicit(parse_length(w, env)?, parse_length(h, env)?),
        _ => return None,
    })
}

fn default_layer(image: BgImage) -> BgLayer {
    BgLayer { image, repeat_x: true, repeat_y: true, size: BgSize::Auto, pos_x: Length::Percent(0.0), pos_y: Length::Percent(0.0) }
}

fn parse_bg_layer(layer: &str, env: &Env) -> (Option<BgLayer>, Option<Color>) {
    let mut image = None;
    let mut color = None;
    let mut out = default_layer(BgImage::Url(String::new()));
    let mut position: Vec<&str> = Vec::new();
    let mut size_words: Vec<&str> = Vec::new();
    let mut after_slash = false;
    for token in tokens(layer) {
        let lower = token.to_ascii_lowercase();
        if let Some(url) = values::parse_url(token) {
            image = Some(BgImage::Url(url));
        } else if lower.contains("gradient(") {
            image = values::parse_gradient(token, env).map(BgImage::Gradient);
        } else if lower == "none" {
        } else if let Some(c) = parse_color(token) {
            color = Some(c);
        } else if lower == "currentcolor" {
            color = Some(CURRENT);
        } else if lower == "/" {
            after_slash = true;
        } else if let Some(rest) = lower.strip_prefix('/') {
            after_slash = true;
            size_words.push(if rest.is_empty() { "auto" } else { token.trim_start_matches('/') });
        } else if after_slash {
            size_words.push(token);
        } else {
            match lower.as_str() {
                "no-repeat" => (out.repeat_x, out.repeat_y) = (false, false),
                "repeat-x" => (out.repeat_x, out.repeat_y) = (true, false),
                "repeat-y" => (out.repeat_x, out.repeat_y) = (false, true),
                "repeat" | "space" | "round" => (out.repeat_x, out.repeat_y) = (true, true),
                "fixed" | "scroll" | "local" | "border-box" | "padding-box" | "content-box" | "text" => {}
                _ => position.push(token),
            }
        }
    }
    if let Some((x, y)) = parse_bg_position(&position, env) {
        (out.pos_x, out.pos_y) = (x, y);
    }
    if !size_words.is_empty() {
        if let Some(size) = parse_bg_size(&size_words.join(" "), env) {
            out.size = size;
        }
    }
    (image.map(|image| BgLayer { image, ..out }), color)
}

fn parse_transform_translate(value: &str, env: &Env) -> (Length, Length) {
    let zero = Length::Px(0.0);
    let mut out = (zero, zero);
    let lower = value.to_ascii_lowercase();
    for token in tokens(&lower) {
        for (name, which) in [("translate3d", 0), ("translate", 0), ("translatex", 1), ("translatey", 2)] {
            if let Some(args) = values::function_args(token, name) {
                let parts = split_commas(args);
                let get = |i: usize| parts.get(i).and_then(|p| parse_length(p, env)).unwrap_or(zero);
                match which {
                    0 => out = (get(0), get(1)),
                    1 => out.0 = get(0),
                    _ => out.1 = get(0),
                }
            }
        }
    }
    out
}

fn ends_animation_keyword(word: &str) -> bool {
    matches!(
        word,
        "none" | "normal" | "reverse" | "alternate" | "alternate-reverse" | "infinite" | "forwards" | "backwards" | "both" | "paused" | "running" | "ease" | "linear" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end"
    ) || word.starts_with("steps(")
        || word.starts_with("cubic-bezier(")
        || word.ends_with('s') && word[..word.len() - 1].trim_end_matches('m').parse::<f32>().is_ok()
}

/// `copy_prop` moves one property's value between two styles, for `inherit`, `initial` and `unset`.
fn copy_prop(dst: &mut Style, src: &Style, name: &str) {
    match name {
        "display" => dst.display = src.display,
        "position" => dst.position = src.position,
        "float" => dst.float = src.float,
        "clear" => dst.clear = src.clear,
        "overflow" => (dst.overflow_x, dst.overflow_y) = (src.overflow_x, src.overflow_y),
        "overflow-x" => dst.overflow_x = src.overflow_x,
        "overflow-y" => dst.overflow_y = src.overflow_y,
        "z-index" => dst.z_index = src.z_index,
        "top" => dst.inset[0] = src.inset[0],
        "right" => dst.inset[1] = src.inset[1],
        "bottom" => dst.inset[2] = src.inset[2],
        "left" => dst.inset[3] = src.inset[3],
        "box-sizing" => dst.border_box = src.border_box,
        "width" => dst.width = src.width,
        "height" => dst.height = src.height,
        "min-width" => dst.min_width = src.min_width,
        "max-width" => dst.max_width = src.max_width,
        "min-height" => dst.min_height = src.min_height,
        "max-height" => dst.max_height = src.max_height,
        "margin" => dst.margin = src.margin,
        "padding" => dst.padding = src.padding,
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => dst.margin[side_of(name)] = src.margin[side_of(name)],
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => dst.padding[side_of(name)] = src.padding[side_of(name)],
        "border" => (dst.border, dst.border_color, dst.border_style) = (src.border, src.border_color, src.border_style),
        "border-width" => dst.border = src.border,
        "border-color" => dst.border_color = src.border_color,
        "border-style" => dst.border_style = src.border_style,
        "border-radius" => dst.radius = src.radius,
        "color" => dst.color = src.color,
        "background" | "background-color" => {
            dst.background = src.background;
            if name == "background" {
                dst.bg_layers = src.bg_layers.clone();
            }
        }
        "background-image" => dst.bg_layers = src.bg_layers.clone(),
        "opacity" => dst.opacity = src.opacity,
        "visibility" => dst.visible = src.visible,
        "box-shadow" => dst.shadows = src.shadows.clone(),
        "font-size" => dst.font_size = src.font_size,
        "font-weight" => dst.bold = src.bold,
        "font-style" => dst.italic = src.italic,
        "font-family" => (dst.mono, dst.serif) = (src.mono, src.serif),
        "font" => {
            dst.font_size = src.font_size;
            dst.bold = src.bold;
            dst.italic = src.italic;
            dst.mono = src.mono;
            dst.serif = src.serif;
            dst.line_height = src.line_height;
        }
        "text-decoration" | "text-decoration-line" => (dst.underline, dst.strike, dst.overline) = (src.underline, src.strike, src.overline),
        "text-align" => dst.align = src.align,
        "line-height" => dst.line_height = src.line_height,
        "text-indent" => dst.text_indent = src.text_indent,
        "letter-spacing" => dst.letter_spacing = src.letter_spacing,
        "word-spacing" => dst.word_spacing = src.word_spacing,
        "white-space" => dst.white_space = src.white_space,
        "text-transform" => dst.transform = src.transform,
        "vertical-align" => dst.vertical_align = src.vertical_align,
        "list-style" | "list-style-type" => dst.list_style = src.list_style,
        "flex-direction" => dst.flex_direction = src.flex_direction,
        "flex-wrap" => dst.flex_wrap = src.flex_wrap,
        "justify-content" => dst.justify_content = src.justify_content,
        "align-items" => dst.align_items = src.align_items,
        "align-content" => dst.align_content = src.align_content,
        "align-self" => dst.align_self = src.align_self,
        "order" => dst.order = src.order,
        "flex-grow" => dst.flex_grow = src.flex_grow,
        "flex-shrink" => dst.flex_shrink = src.flex_shrink,
        "flex-basis" => dst.flex_basis = src.flex_basis,
        "row-gap" => dst.row_gap = src.row_gap,
        "column-gap" => dst.column_gap = src.column_gap,
        "gap" => (dst.row_gap, dst.column_gap) = (src.row_gap, src.column_gap),
        "object-fit" => dst.object_fit = src.object_fit,
        "content" => dst.content = src.content.clone(),
        "pointer-events" => dst.pointer_events = src.pointer_events,
        "border-collapse" => dst.border_collapse = src.border_collapse,
        "border-spacing" => dst.border_spacing = src.border_spacing,
        _ => {}
    }
}

fn is_inherited(name: &str) -> bool {
    matches!(
        name,
        "color" | "visibility" | "font-size" | "font-weight" | "font-style" | "font-family" | "font" | "text-decoration" | "text-decoration-line" | "text-align" | "line-height" | "text-indent" | "letter-spacing"
            | "word-spacing" | "white-space" | "text-transform" | "list-style" | "list-style-type" | "pointer-events" | "border-collapse" | "border-spacing"
    )
}

/// Applies one declaration to `style`. `value` has had `var()` substituted already.
fn apply(style: &mut Style, parent: &Style, name: &str, value: &str, env: &Env) {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "inherit" => return copy_prop(style, parent, name),
        "initial" | "revert" | "revert-layer" => return copy_prop(style, &Style::root(), name),
        "unset" => return if is_inherited(name) { copy_prop(style, parent, name) } else { copy_prop(style, &Style::root(), name) },
        _ => {}
    }
    let len = |text: &str| parse_length(text, env);
    match name {
        "display" => {
            let first = lower.split_whitespace().next().unwrap_or("");
            let inline_flow = lower.contains("inline");
            style.display = match lower.as_str() {
                "none" => Display::None,
                "contents" => Display::Contents,
                "block" | "flow-root" | "-webkit-box" | "-moz-box" | "-ms-flexbox" | "run-in" => Display::Block,
                "flex" | "-webkit-flex" | "block flex" => Display::Flex,
                "inline-flex" | "-webkit-inline-flex" | "inline flex" => Display::InlineFlex,
                "grid" | "block grid" => Display::Grid,
                "inline-grid" | "inline grid" => Display::InlineGrid,
                "inline" => Display::Inline,
                "inline-block" | "-webkit-inline-box" | "inline flow-root" => Display::InlineBlock,
                "list-item" => Display::ListItem,
                "table" => Display::Table,
                "inline-table" => Display::InlineTable,
                "table-row-group" | "table-header-group" | "table-footer-group" => Display::TableRowGroup,
                "table-row" => Display::TableRow,
                "table-cell" => Display::TableCell,
                "table-caption" => Display::TableCaption,
                "table-column" | "table-column-group" => Display::TableColumn,
                _ => match (first, inline_flow) {
                    ("inline", _) => Display::Inline,
                    _ => style.display,
                },
            };
            if lower == "-webkit-box" || lower == "-moz-box" {
                style.line_clamp = style.line_clamp.max(0);
            }
        }
        "position" => {
            style.position = match lower.as_str() {
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                "sticky" | "-webkit-sticky" => Position::Sticky,
                _ => Position::Static,
            }
        }
        "float" => {
            style.float = match lower.as_str() {
                "left" | "inline-start" => Float::Left,
                "right" | "inline-end" => Float::Right,
                _ => Float::None,
            }
        }
        "clear" => {
            style.clear = match lower.as_str() {
                "left" | "inline-start" => Clear::Left,
                "right" | "inline-end" => Clear::Right,
                "both" => Clear::Both,
                _ => Clear::None,
            }
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            let parse = |w: &str| match w {
                "hidden" | "clip" => Overflow::Hidden,
                "scroll" => Overflow::Scroll,
                "auto" | "overlay" => Overflow::Auto,
                _ => Overflow::Visible,
            };
            let words: Vec<&str> = lower.split_whitespace().collect();
            match name {
                "overflow" => {
                    let x = parse(words.first().copied().unwrap_or("visible"));
                    let y = parse(words.get(1).copied().unwrap_or(words.first().copied().unwrap_or("visible")));
                    (style.overflow_x, style.overflow_y) = (x, y);
                }
                "overflow-x" => style.overflow_x = parse(&lower),
                _ => style.overflow_y = parse(&lower),
            }
        }
        "z-index" => style.z_index = lower.parse::<i32>().ok(),
        "top" | "right" | "bottom" | "left" | "inset-block-start" | "inset-inline-end" | "inset-block-end" | "inset-inline-start" => {
            if let Some(l) = len(&lower) {
                style.inset[side_of(name)] = l;
            }
        }
        "inset" => {
            if let Some(v) = box_values(&lower, env) {
                style.inset = v;
            }
        }
        "inset-inline" | "inset-block" => {
            if let Some(v) = box_values(&lower, env) {
                let (a, b) = (v[0], v[1]);
                if name == "inset-inline" {
                    style.inset[3] = a;
                    style.inset[1] = b;
                } else {
                    style.inset[0] = a;
                    style.inset[2] = b;
                }
            }
        }
        "box-sizing" => style.border_box = lower == "border-box",
        "width" | "inline-size" => style.width = len(&lower).unwrap_or(style.width),
        "height" | "block-size" => style.height = len(&lower).unwrap_or(style.height),
        "min-width" | "min-inline-size" => style.min_width = len(&lower).unwrap_or(style.min_width),
        "max-width" | "max-inline-size" => style.max_width = len(&lower).unwrap_or(style.max_width),
        "min-height" | "min-block-size" => style.min_height = len(&lower).unwrap_or(style.min_height),
        "max-height" | "max-block-size" => style.max_height = len(&lower).unwrap_or(style.max_height),
        "aspect-ratio" => {
            style.aspect_ratio = lower.split_whitespace().filter(|w| *w != "auto").collect::<Vec<_>>().join(" ").split_once('/').and_then(|(w, h)| Some(w.trim().parse::<f32>().ok()? / h.trim().parse::<f32>().ok()?)).or_else(|| lower.parse::<f32>().ok()).filter(|r| *r > 0.0)
        }
        "margin" => {
            if let Some(v) = box_values(&lower, env) {
                style.margin = v;
            }
        }
        "padding" => {
            if let Some(v) = box_values(&lower, env) {
                style.padding = v;
            }
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" | "margin-inline-start" | "margin-inline-end" | "margin-block-start" | "margin-block-end" | "padding-top" | "padding-right" | "padding-bottom"
        | "padding-left" | "padding-inline-start" | "padding-inline-end" | "padding-block-start" | "padding-block-end" => {
            if let Some(length) = len(&lower) {
                if name.starts_with("margin") {
                    style.margin[side_of(name)] = length;
                } else {
                    style.padding[side_of(name)] = length;
                }
            }
        }
        "margin-inline" | "margin-block" | "padding-inline" | "padding-block" => {
            if let Some(v) = box_values(&lower, env) {
                let target = if name.starts_with("margin") { &mut style.margin } else { &mut style.padding };
                if name.ends_with("inline") {
                    target[3] = v[0];
                    target[1] = v[1];
                } else {
                    target[0] = v[0];
                    target[2] = v[1];
                }
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" | "border-inline" | "border-block" | "border-inline-start" | "border-inline-end" | "border-block-start" | "border-block-end" => {
            let sides: Vec<usize> = match name {
                "border" => alloc::vec![0, 1, 2, 3],
                "border-inline" => alloc::vec![1, 3],
                "border-block" => alloc::vec![0, 2],
                other => alloc::vec![side_of(other)],
            };
            let (mut width, mut color, mut bstyle) = (None, None, None);
            for token in tokens(&lower) {
                if let Some(s) = border_style_of(token) {
                    bstyle = Some(s);
                } else if let Some(w) = border_width(token, env) {
                    width = Some(w);
                } else if token == "currentcolor" {
                    color = Some(CURRENT);
                } else if let Some(c) = parse_color(token) {
                    color = Some(c);
                }
            }
            for side in sides {
                let s = bstyle.unwrap_or(BorderStyle::None);
                style.border_style[side] = s;
                style.border[side] = if s == BorderStyle::None { 0.0 } else { width.unwrap_or(3.0) };
                style.border_color[side] = color.unwrap_or(CURRENT);
            }
        }
        "border-width" => {
            if let Some(v) = tokens(&lower).iter().map(|t| border_width(t, env)).collect::<Option<Vec<f32>>>() {
                let v = match v.len() {
                    1 => [v[0]; 4],
                    2 => [v[0], v[1], v[0], v[1]],
                    3 => [v[0], v[1], v[2], v[1]],
                    4 => [v[0], v[1], v[2], v[3]],
                    _ => return,
                };
                style.border = v;
            }
        }
        "border-color" => {
            let colors: Vec<Color> = tokens(&lower).iter().filter_map(|t| if *t == "currentcolor" { Some(CURRENT) } else { parse_color(t) }).collect();
            style.border_color = match colors.len() {
                1 => [colors[0]; 4],
                2 => [colors[0], colors[1], colors[0], colors[1]],
                3 => [colors[0], colors[1], colors[2], colors[1]],
                4 => [colors[0], colors[1], colors[2], colors[3]],
                _ => style.border_color,
            };
        }
        "border-style" => {
            let styles: Vec<BorderStyle> = tokens(&lower).iter().filter_map(|t| border_style_of(t)).collect();
            let sides = match styles.len() {
                1 => [styles[0]; 4],
                2 => [styles[0], styles[1], styles[0], styles[1]],
                3 => [styles[0], styles[1], styles[2], styles[1]],
                4 => [styles[0], styles[1], styles[2], styles[3]],
                _ => return,
            };
            for side in 0..4 {
                if style.border_style[side] == BorderStyle::None && sides[side] != BorderStyle::None && style.border[side] == 0.0 {
                    style.border[side] = 3.0;
                }
                style.border_style[side] = sides[side];
                if sides[side] == BorderStyle::None {
                    style.border[side] = 0.0;
                }
            }
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" | "border-inline-start-width" | "border-inline-end-width" | "border-block-start-width" | "border-block-end-width" => {
            if let Some(w) = border_width(&lower, env) {
                style.border[side_of(name)] = w;
            }
        }
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" | "border-inline-start-color" | "border-inline-end-color" | "border-block-start-color" | "border-block-end-color" => {
            if let Some(c) = parse_color(&lower).or_else(|| (lower == "currentcolor").then_some(CURRENT)) {
                style.border_color[side_of(name)] = c;
            }
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            if let Some(s) = border_style_of(&lower) {
                let side = side_of(name);
                if style.border_style[side] == BorderStyle::None && s != BorderStyle::None && style.border[side] == 0.0 {
                    style.border[side] = 3.0;
                }
                style.border_style[side] = s;
                if s == BorderStyle::None {
                    style.border[side] = 0.0;
                }
            }
        }
        "border-radius" | "border-top-left-radius" | "border-top-right-radius" | "border-bottom-right-radius" | "border-bottom-left-radius" => {
            let first = lower.split('/').next().unwrap_or("");
            if name == "border-radius" {
                if let Some(v) = box_values(first, env) {
                    style.radius = v;
                }
            } else if let Some(l) = tokens(first).first().and_then(|t| len(t)) {
                let corner = match name {
                    "border-top-left-radius" => 0,
                    "border-top-right-radius" => 1,
                    "border-bottom-right-radius" => 2,
                    _ => 3,
                };
                style.radius[corner] = l;
            }
        }
        "color" => {
            if lower == "currentcolor" {
                style.color = parent.color;
            } else if let Some(color) = parse_color(&lower) {
                style.color = color;
            }
        }
        "background-color" => {
            if lower == "currentcolor" {
                style.background = style.color;
            } else if let Some(color) = parse_color(&lower) {
                style.background = color;
            }
        }
        "background" => {
            let mut layers = Vec::new();
            let mut color = None;
            for layer in split_commas(value) {
                let (l, c) = parse_bg_layer(layer, env);
                layers.extend(l);
                if c.is_some() {
                    color = c;
                }
            }
            style.bg_layers = Rc::new(layers);
            style.background = match color {
                Some(CURRENT) => style.color,
                Some(c) => c,
                None => 0,
            };
        }
        "background-image" => {
            let mut layers = Vec::new();
            for layer in split_commas(value) {
                if let Some(url) = values::parse_url(layer.trim()) {
                    layers.push(default_layer(BgImage::Url(url)));
                } else if let Some(g) = values::parse_gradient(layer.trim(), env) {
                    layers.push(default_layer(BgImage::Gradient(g)));
                }
            }
            style.bg_layers = Rc::new(layers);
        }
        "background-repeat" | "background-size" | "background-position" | "background-position-x" | "background-position-y" => {
            let layers = Rc::make_mut(&mut style.bg_layers);
            for (n, part) in split_commas(value).into_iter().enumerate() {
                let Some(layer) = layers.get_mut(n).or_else(|| if n > 0 { None } else { None }) else { continue };
                let words = tokens(part.trim());
                match name {
                    "background-repeat" => match words.as_slice() {
                        ["repeat-x"] => (layer.repeat_x, layer.repeat_y) = (true, false),
                        ["repeat-y"] => (layer.repeat_x, layer.repeat_y) = (false, true),
                        ["no-repeat"] => (layer.repeat_x, layer.repeat_y) = (false, false),
                        [x, y] => (layer.repeat_x, layer.repeat_y) = (*x != "no-repeat", *y != "no-repeat"),
                        _ => (layer.repeat_x, layer.repeat_y) = (true, true),
                    },
                    "background-size" => {
                        if let Some(size) = parse_bg_size(part, env) {
                            layer.size = size;
                        }
                    }
                    "background-position-x" => {
                        if let Some(l) = words.first().and_then(|w| position_keyword(w).or_else(|| len(w))) {
                            layer.pos_x = l;
                        }
                    }
                    "background-position-y" => {
                        if let Some(l) = words.first().and_then(|w| position_keyword(w).or_else(|| len(w))) {
                            layer.pos_y = l;
                        }
                    }
                    _ => {
                        if let Some((x, y)) = parse_bg_position(&words, env) {
                            (layer.pos_x, layer.pos_y) = (x, y);
                        }
                    }
                }
            }
        }
        "opacity" => {
            let v = match lower.strip_suffix('%') {
                Some(p) => p.trim().parse::<f32>().ok().map(|p| p / 100.0),
                None => lower.parse::<f32>().ok(),
            };
            if let Some(v) = v {
                style.opacity = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
        "visibility" => style.visible = !matches!(lower.as_str(), "hidden" | "collapse"),
        "box-shadow" => style.shadows = Rc::new(values::parse_shadows(value, env)),
        "outline" | "outline-width" | "outline-color" | "outline-style" | "outline-offset" => {
            let mut outline = style.outline.unwrap_or(Outline { width: 3.0, color: CURRENT, offset: 0.0 });
            match name {
                "outline" => {
                    let mut hidden = false;
                    outline.width = 3.0;
                    for token in tokens(&lower) {
                        if matches!(token, "none" | "hidden") {
                            hidden = true;
                        } else if let Some(w) = border_width(token, env) {
                            outline.width = w;
                        } else if let Some(c) = parse_color(token) {
                            outline.color = c;
                        }
                    }
                    style.outline = if hidden || outline.width <= 0.0 { None } else { Some(outline) };
                    return;
                }
                "outline-width" => outline.width = border_width(&lower, env).unwrap_or(outline.width),
                "outline-color" => outline.color = parse_color(&lower).unwrap_or(outline.color),
                "outline-offset" => {
                    if let Some(Length::Px(px)) = len(&lower) {
                        outline.offset = px;
                    }
                }
                _ => {
                    if matches!(lower.as_str(), "none" | "hidden") {
                        style.outline = None;
                        return;
                    }
                }
            }
            style.outline = Some(outline);
        }
        "transform" | "translate" => style.translate = parse_transform_translate(&lower, env),
        "font-size" => {
            if let Some(size) = parse_font_size(value, env) {
                style.font_size = size.max(0.0);
            }
        }
        "font-family" => {
            let (mono, serif) = family_kind(value);
            style.mono = mono;
            style.serif = serif;
        }
        "font-weight" => {
            style.bold = match lower.as_str() {
                "bold" | "bolder" => true,
                "normal" | "lighter" => false,
                number => number.parse::<f32>().map(|n| n >= 600.0).unwrap_or(style.bold),
            }
        }
        "font-style" => style.italic = lower.starts_with("italic") || lower.starts_with("oblique"),
        "font" => {
            let words = tokens(&lower);
            let mut family_from = words.len();
            for (i, token) in words.iter().enumerate() {
                let size_part = token.split('/').next().unwrap_or(token);
                match *token {
                    "italic" | "oblique" => style.italic = true,
                    "bold" | "bolder" => style.bold = true,
                    "normal" | "small-caps" | "lighter" | "condensed" | "expanded" => {
                        if *token == "lighter" {
                            style.bold = false;
                        }
                    }
                    _ => {
                        if let Ok(n) = token.parse::<f32>() {
                            if (100.0..=900.0).contains(&n) && n % 100.0 == 0.0 {
                                style.bold = n >= 600.0;
                                continue;
                            }
                        }
                        if let Some(size) = parse_font_size(size_part, env) {
                            style.font_size = size.max(0.0);
                            if let Some((_, lh)) = token.split_once('/') {
                                style.line_height = if lh == "normal" {
                                    LineHeight::Normal
                                } else if let Ok(f) = lh.parse::<f32>() {
                                    LineHeight::Factor(f)
                                } else {
                                    match parse_length(lh, &Env { font_size: style.font_size, ..*env }) {
                                        Some(Length::Px(px)) => LineHeight::Px(px),
                                        Some(Length::Percent(p)) => LineHeight::Factor(p / 100.0),
                                        _ => style.line_height,
                                    }
                                };
                            }
                            family_from = i + 1;
                            break;
                        }
                    }
                }
            }
            if family_from < words.len() {
                let (mono, serif) = family_kind(&words[family_from..].join(" "));
                style.mono = mono;
                style.serif = serif;
            }
        }
        "text-decoration" | "text-decoration-line" => {
            style.underline = lower.contains("underline");
            style.strike = lower.contains("line-through");
            style.overline = lower.contains("overline");
            if lower.trim() == "none" || lower.trim() == "initial" {
                style.underline = false;
                style.strike = false;
                style.overline = false;
            }
            if let Some(c) = tokens(&lower).into_iter().find_map(parse_color) {
                style.decoration_color = c;
            }
        }
        "text-decoration-color" => {
            if let Some(c) = parse_color(&lower) {
                style.decoration_color = c;
            }
        }
        "text-align" => {
            style.align = match lower.as_str() {
                "center" | "-webkit-center" | "-moz-center" => Align::Center,
                "right" | "end" | "-webkit-right" => Align::Right,
                "justify" | "justify-all" => Align::Justify,
                _ => Align::Left,
            }
        }
        "text-transform" => {
            style.transform = match lower.as_str() {
                "uppercase" => Transform::Upper,
                "lowercase" => Transform::Lower,
                "capitalize" => Transform::Capitalize,
                _ => Transform::None,
            }
        }
        "text-indent" => {
            if let Some(l) = tokens(&lower).first().and_then(|t| len(t)) {
                style.text_indent = l;
            }
        }
        "letter-spacing" | "word-spacing" => {
            let px = match len(&lower) {
                Some(Length::Px(px)) => px,
                Some(_) | None => 0.0,
            };
            if name == "letter-spacing" {
                style.letter_spacing = px;
            } else {
                style.word_spacing = px;
            }
        }
        "line-height" => {
            style.line_height = if lower == "normal" {
                LineHeight::Normal
            } else if let Ok(factor) = lower.parse::<f32>() {
                LineHeight::Factor(factor)
            } else {
                match parse_length(&lower, env) {
                    Some(Length::Px(px)) => LineHeight::Px(px),
                    Some(Length::Percent(p)) => LineHeight::Factor(p / 100.0),
                    _ => style.line_height,
                }
            }
        }
        "white-space" => {
            style.white_space = match lower.as_str() {
                "pre" => WhiteSpace::Pre,
                "pre-wrap" | "break-spaces" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                "nowrap" => WhiteSpace::NoWrap,
                _ => WhiteSpace::Normal,
            }
        }
        "word-break" | "overflow-wrap" | "word-wrap" => {
            if matches!(lower.as_str(), "break-all" | "break-word" | "anywhere") {
                style.break_words = true;
            } else if matches!(lower.as_str(), "normal" | "keep-all") {
                style.break_words = false;
            }
        }
        "text-overflow" => style.ellipsis = lower.contains("ellipsis"),
        "vertical-align" => {
            style.vertical_align = match lower.as_str() {
                "baseline" => VAlign::Baseline,
                "sub" => VAlign::Sub,
                "super" => VAlign::Super,
                "top" => VAlign::Top,
                "text-top" => VAlign::TextTop,
                "middle" => VAlign::Middle,
                "bottom" => VAlign::Bottom,
                "text-bottom" => VAlign::TextBottom,
                other => match parse_length(other, env) {
                    Some(Length::Px(px)) => VAlign::Offset(px),
                    Some(Length::Percent(p)) => VAlign::Offset(env.font_size * 1.2 * p / 100.0),
                    _ => style.vertical_align,
                },
            }
        }
        "list-style" | "list-style-type" | "list-style-position" => {
            for token in tokens(&lower) {
                match token {
                    "none" => style.list_style = ListStyle::None,
                    "disc" => style.list_style = ListStyle::Disc,
                    "circle" => style.list_style = ListStyle::Circle,
                    "square" => style.list_style = ListStyle::Square,
                    "decimal" | "decimal-leading-zero" => style.list_style = ListStyle::Decimal,
                    "lower-alpha" | "lower-latin" => style.list_style = ListStyle::LowerAlpha,
                    "upper-alpha" | "upper-latin" => style.list_style = ListStyle::UpperAlpha,
                    "lower-roman" => style.list_style = ListStyle::LowerRoman,
                    "upper-roman" => style.list_style = ListStyle::UpperRoman,
                    "inside" => style.list_inside = true,
                    "outside" => style.list_inside = false,
                    _ => {}
                }
            }
        }
        "-webkit-line-clamp" | "line-clamp" => style.line_clamp = lower.parse().unwrap_or(0),
        "flex-direction" => {
            style.flex_direction = match lower.as_str() {
                "row-reverse" => FlexDir::RowReverse,
                "column" => FlexDir::Column,
                "column-reverse" => FlexDir::ColumnReverse,
                _ => FlexDir::Row,
            }
        }
        "flex-wrap" => {
            style.flex_wrap = match lower.as_str() {
                "wrap" => FlexWrap::Wrap,
                "wrap-reverse" => FlexWrap::WrapReverse,
                _ => FlexWrap::NoWrap,
            }
        }
        "flex-flow" => {
            for token in tokens(&lower) {
                apply(style, parent, "flex-direction", token, env);
                apply(style, parent, "flex-wrap", token, env);
            }
        }
        "justify-content" => style.justify_content = place_of(&lower).unwrap_or(style.justify_content),
        "align-items" => style.align_items = place_of(&lower).unwrap_or(style.align_items),
        "align-content" => style.align_content = place_of(&lower).unwrap_or(style.align_content),
        "align-self" => style.align_self = place_of(&lower).unwrap_or(style.align_self),
        "justify-items" => style.justify_items = place_of(&lower).unwrap_or(style.justify_items),
        "justify-self" => style.justify_self = place_of(&lower).unwrap_or(style.justify_self),
        "place-items" | "place-content" | "place-self" => {
            let words = tokens(&lower);
            let first = words.first().and_then(|w| place_of(w));
            let second = words.get(1).and_then(|w| place_of(w)).or(first);
            if let (Some(a), Some(j)) = (first, second) {
                match name {
                    "place-items" => (style.align_items, style.justify_items) = (a, j),
                    "place-content" => (style.align_content, style.justify_content) = (a, j),
                    _ => (style.align_self, style.justify_self) = (a, j),
                }
            }
        }
        "order" => style.order = lower.parse().unwrap_or(0),
        "flex-grow" => style.flex_grow = lower.parse::<f32>().unwrap_or(0.0).max(0.0),
        "flex-shrink" => style.flex_shrink = lower.parse::<f32>().unwrap_or(1.0).max(0.0),
        "flex-basis" => style.flex_basis = if lower == "content" { Length::Auto } else { len(&lower).unwrap_or(Length::Auto) },
        "flex" => {
            match lower.as_str() {
                "none" => (style.flex_grow, style.flex_shrink, style.flex_basis) = (0.0, 0.0, Length::Auto),
                "auto" => (style.flex_grow, style.flex_shrink, style.flex_basis) = (1.0, 1.0, Length::Auto),
                "initial" => (style.flex_grow, style.flex_shrink, style.flex_basis) = (0.0, 1.0, Length::Auto),
                _ => {
                    let mut numbers = Vec::new();
                    let mut basis = None;
                    for token in tokens(&lower) {
                        if let Ok(n) = token.parse::<f32>() {
                            numbers.push(n);
                        } else if let Some(l) = len(token) {
                            basis = Some(l);
                        } else if token == "content" {
                            basis = Some(Length::Auto);
                        }
                    }
                    style.flex_grow = numbers.first().copied().unwrap_or(1.0).max(0.0);
                    style.flex_shrink = numbers.get(1).copied().unwrap_or(1.0).max(0.0);
                    style.flex_basis = basis.unwrap_or(if numbers.is_empty() { Length::Auto } else { Length::Percent(0.0) });
                }
            }
        }
        "gap" | "grid-gap" => {
            let words = tokens(&lower);
            let first = words.first().and_then(|w| len(w));
            let second = words.get(1).and_then(|w| len(w)).or(first);
            if let (Some(r), Some(c)) = (first, second) {
                (style.row_gap, style.column_gap) = (r, c);
            }
        }
        "row-gap" | "grid-row-gap" => style.row_gap = len(&lower).unwrap_or(style.row_gap),
        "column-gap" | "grid-column-gap" => style.column_gap = len(&lower).unwrap_or(style.column_gap),
        "grid-template-columns" | "grid-template-rows" => {
            if let Some(list) = parse_track_list(&lower, env) {
                let grid = Rc::make_mut(style.grid.get_or_insert_with(|| Rc::new(GridStyle::default())));
                if name.ends_with("columns") {
                    grid.columns = list;
                } else {
                    grid.rows = list;
                }
            }
        }
        "grid-template-areas" => {
            let areas = if lower == "none" { Vec::new() } else { parse_areas(value) };
            Rc::make_mut(style.grid.get_or_insert_with(|| Rc::new(GridStyle::default()))).areas = areas;
        }
        "grid-template" => {
            if let Some((rows, columns)) = lower.split_once('/') {
                apply(style, parent, "grid-template-rows", rows, env);
                apply(style, parent, "grid-template-columns", columns, env);
            } else {
                apply(style, parent, "grid-template-areas", value, env);
            }
        }
        "grid-auto-columns" | "grid-auto-rows" => {
            if let Some(track) = tokens(&lower).first().and_then(|t| parse_track(t, env)) {
                let grid = Rc::make_mut(style.grid.get_or_insert_with(|| Rc::new(GridStyle::default())));
                if name.ends_with("columns") {
                    grid.auto_columns = track;
                } else {
                    grid.auto_rows = track;
                }
            }
        }
        "grid-auto-flow" => {
            let grid = Rc::make_mut(style.grid.get_or_insert_with(|| Rc::new(GridStyle::default())));
            grid.column_flow = lower.contains("column");
            grid.dense = lower.contains("dense");
        }
        "grid-column" => style.grid_column = parse_grid_pair(&lower),
        "grid-row" => style.grid_row = parse_grid_pair(&lower),
        "grid-column-start" => style.grid_column.0 = parse_grid_line(&lower),
        "grid-column-end" => style.grid_column.1 = parse_grid_line(&lower),
        "grid-row-start" => style.grid_row.0 = parse_grid_line(&lower),
        "grid-row-end" => style.grid_row.1 = parse_grid_line(&lower),
        "grid-area" => {
            let parts: Vec<&str> = lower.split('/').map(str::trim).collect();
            if parts.len() == 1 && parse_grid_line(parts[0]) != GridLine::Auto && parts[0].parse::<i32>().is_err() && !parts[0].starts_with("span") {
                style.grid_area = Some(Rc::from(parts[0]));
            } else {
                style.grid_row = (parse_grid_line(parts[0]), parts.get(2).map_or(GridLine::Auto, |p| parse_grid_line(p)));
                style.grid_column = (parts.get(1).map_or(GridLine::Auto, |p| parse_grid_line(p)), parts.get(3).map_or(GridLine::Auto, |p| parse_grid_line(p)));
            }
        }
        "border-collapse" => style.border_collapse = lower == "collapse",
        "border-spacing" => {
            let words = tokens(&lower);
            let px = |w: Option<&&str>| match w.and_then(|w| len(w)) {
                Some(Length::Px(p)) => Some(p),
                _ => None,
            };
            if let Some(h) = px(words.first()) {
                style.border_spacing = (h, px(words.get(1)).unwrap_or(h));
            }
        }
        "table-layout" => style.table_fixed = lower == "fixed",
        "object-fit" => {
            style.object_fit = match lower.as_str() {
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ => ObjectFit::Fill,
            }
        }
        "content" => {
            style.content = if matches!(lower.as_str(), "none" | "normal") { None } else { Some(Rc::from(value)) };
        }
        "pointer-events" => style.pointer_events = lower != "none",
        "cursor" => style.clickable = lower.starts_with("pointer"),
        "animation" | "animation-name" => {
            let name_token = if name == "animation" {
                tokens(&lower).into_iter().find(|t| !ends_animation_keyword(t) && t.parse::<f32>().is_err())
            } else {
                Some(lower.as_str()).filter(|n| *n != "none")
            };
            style.animation = name_token.map(Rc::from);
        }
        "-webkit-box-orient" | "-webkit-text-size-adjust" | "text-size-adjust" => {}
        _ => {}
    }
}

// ---- the cascade ------------------------------------------------------------------------------------

/// A style for a generated box (`::before`, `::after`).
#[derive(Clone, Default)]
pub struct PseudoStyles {
    pub before: Option<Rc<Style>>,
    pub after: Option<Rc<Style>>,
    pub placeholder: Option<Rc<Style>>,
}

/// Owns the stylesheets, their rule index and the computed style of every node.
pub struct StyleEngine {
    /// `[0]` is the user agent sheet; the page's sheets follow in source order.
    pub sheets: Vec<Stylesheet>,
    pub index: RuleIndex,
    keyframes: BTreeMap<String, Vec<Declaration>>,
    pub styles: Vec<Rc<Style>>,
    pub pseudo: BTreeMap<NodeId, PseudoStyles>,
    viewport: (f32, f32),
    root_font: f32,
    initial: Rc<Style>,
}

struct Found<'a> {
    key: (u8, u8, u32, u32),
    declaration: &'a Declaration,
}

impl StyleEngine {
    pub fn new(author: Vec<Stylesheet>, viewport: (f32, f32), scripting: bool) -> StyleEngine {
        let media = css::Media { width: viewport.0 as i32, height: viewport.1 as i32, scripting };
        let mut sheets = alloc::vec![css::parse_stylesheet(UA_CSS, &media)];
        sheets.extend(author);
        let index = RuleIndex::build(&sheets);
        StyleEngine {
            sheets,
            index,
            keyframes: BTreeMap::new(),
            styles: Vec::new(),
            pseudo: BTreeMap::new(),
            viewport,
            root_font: 16.0,
            initial: Rc::new(Style::root()),
        }
    }

    /// Registers the end state of `@keyframes` blocks so animated pages render in their final frame.
    pub fn set_keyframes(&mut self, keyframes: BTreeMap<String, Vec<Declaration>>) {
        self.keyframes = keyframes;
    }

    pub fn style(&self, id: NodeId) -> &Style {
        self.styles.get(id).map_or(&*self.initial, |s| &**s)
    }

    /// Computes every node's style from scratch.
    pub fn compute_all(&mut self, dom: &Dom, cx: &MatchCx) {
        self.styles.clear();
        self.styles.resize(dom.nodes.len(), self.initial.clone());
        self.pseudo.clear();
        self.root_font = 16.0;
        self.compute_subtree(dom, ROOT, cx);
    }

    /// Recomputes the styles of the subtrees below `roots` (and the roots themselves).
    pub fn recompute(&mut self, dom: &Dom, roots: &[NodeId], cx: &MatchCx) {
        if self.styles.len() < dom.nodes.len() {
            self.styles.resize(dom.nodes.len(), self.initial.clone());
        }
        for &root in roots {
            self.pseudo.remove(&root);
            self.compute_subtree(dom, root, cx);
        }
    }

    /// Recomputes the styles of `nodes` themselves without descending into their children. Used
    /// for the ancestors of a hovered element, whose own `:hover` styles may change while their
    /// other children stay as they are.
    pub fn recompute_shallow(&mut self, dom: &Dom, nodes: &[NodeId], cx: &MatchCx) {
        if self.styles.len() < dom.nodes.len() {
            self.styles.resize(dom.nodes.len(), self.initial.clone());
        }
        let mut order: Vec<NodeId> = nodes.to_vec();
        order.sort_by_key(|&n| {
            let mut depth = 0usize;
            let mut up = dom.nodes[n].parent;
            while let Some(p) = up {
                depth += 1;
                up = dom.nodes[p].parent;
            }
            depth
        });
        order.dedup();
        let mut matched: Vec<Matched> = Vec::new();
        for node in order {
            let parent = match dom.nodes[node].parent {
                Some(p) => self.styles[p].clone(),
                None => self.initial.clone(),
            };
            let base = Rc::new(parent.inherit());
            matched.clear();
            let style = match &dom.nodes[node].kind {
                NodeKind::Element { .. } => {
                    let (style, pseudo) = self.compute_element(dom, node, &parent, &base, cx, &mut matched);
                    if let Some(pseudo) = pseudo {
                        self.pseudo.insert(node, pseudo);
                    } else {
                        self.pseudo.remove(&node);
                    }
                    style
                }
                _ => base,
            };
            self.styles[node] = style;
        }
    }

    fn compute_subtree(&mut self, dom: &Dom, start: NodeId, cx: &MatchCx) {
        let parent: Rc<Style> = match dom.nodes[start].parent {
            Some(p) => self.styles[p].clone(),
            None => self.initial.clone(),
        };
        let mut bases: BTreeMap<usize, Rc<Style>> = BTreeMap::new();
        let mut stack: Vec<(NodeId, Rc<Style>)> = alloc::vec![(start, parent)];
        let mut matched: Vec<Matched> = Vec::new();
        while let Some((node, parent)) = stack.pop() {
            let key = Rc::as_ptr(&parent) as usize;
            let base = bases.entry(key).or_insert_with(|| Rc::new(parent.inherit())).clone();
            let style = match &dom.nodes[node].kind {
                NodeKind::Element { .. } => {
                    let (style, pseudo) = self.compute_element(dom, node, &parent, &base, cx, &mut matched);
                    if let Some(pseudo) = pseudo {
                        self.pseudo.insert(node, pseudo);
                    } else {
                        self.pseudo.remove(&node);
                    }
                    style
                }
                NodeKind::Document | NodeKind::Fragment => self.initial.clone(),
                _ => base,
            };
            if dom.tag(node) == Some("html") {
                self.root_font = style.font_size;
            }
            self.styles[node] = style.clone();
            for &child in dom.nodes[node].children.iter().rev() {
                stack.push((child, style.clone()));
            }
        }
    }

    fn env(&self, style: &Style, parent: &Style) -> Env {
        Env { font_size: style.font_size, root_font_size: self.root_font, parent_font_size: parent.font_size, viewport: self.viewport }
    }

    fn compute_element(&self, dom: &Dom, node: NodeId, parent: &Rc<Style>, base: &Rc<Style>, cx: &MatchCx, matched: &mut Vec<Matched>) -> (Rc<Style>, Option<PseudoStyles>) {
        self.index.collect(&self.sheets, dom, node, cx, matched);
        let hints = presentational(dom, node);
        let inline = dom.attr(node, "style").map(parse_declarations).unwrap_or_default();
        let own: Vec<Matched> = matched.iter().filter(|m| m.pseudo.is_none()).copied().collect();
        let style = if own.is_empty() && hints.is_empty() && inline.is_empty() { base.clone() } else { self.cascade(base, parent, &hints, &own, &inline) };
        let pseudo = if self.index.has_pseudo_elements && matched.iter().any(|m| m.pseudo.is_some()) { Some(self.compute_pseudos(&style, matched)) } else { None };
        (style, pseudo)
    }

    fn cascade(&self, base: &Rc<Style>, parent: &Style, hints: &[Declaration], matched: &[Matched], inline: &[Declaration]) -> Rc<Style> {
        let mut found: Vec<Found> = Vec::new();
        let mut order = 0u32;
        for hint in hints {
            found.push(Found { key: (0, 0, 0, order), declaration: hint });
            order += 1;
        }
        let mut by_order: Vec<&Matched> = matched.iter().collect();
        by_order.sort_by_key(|m| (m.sheet, m.rule));
        for m in by_order {
            let origin = if m.sheet == 0 { 1u8 } else { 2u8 };
            for declaration in &self.sheets[m.sheet as usize].rules[m.rule as usize].declarations {
                found.push(Found { key: (declaration.important as u8, origin, m.specificity, order), declaration });
                order += 1;
            }
        }
        for declaration in inline {
            found.push(Found { key: (declaration.important as u8, 3, 0, order), declaration });
            order += 1;
        }
        found.sort_by_key(|f| f.key);
        let mut style: Style = (**base).clone();
        // Custom properties first, so every other declaration can read them.
        if found.iter().any(|f| f.declaration.name.starts_with("--")) {
            let mut vars: Vars = (*style.vars).clone();
            for f in found.iter().filter(|f| f.declaration.name.starts_with("--")) {
                vars.insert(f.declaration.name.clone(), f.declaration.value.clone());
            }
            let resolved: Vec<(String, String)> = vars.iter().filter(|(_, v)| v.contains("var(")).map(|(k, v)| (k.clone(), values::substitute_vars(v, &vars).unwrap_or_default())).collect();
            for (k, v) in resolved {
                vars.insert(k, v);
            }
            style.vars = Rc::new(vars);
        }
        let vars = style.vars.clone();
        let mut env = self.env(&style, parent);
        // Font size first, so em units in the other properties see the final size.
        for f in found.iter().filter(|f| matches!(f.declaration.name.as_str(), "font-size" | "font")) {
            if let Some(value) = self.resolve_value(&f.declaration.value, &vars) {
                apply(&mut style, parent, &f.declaration.name, &value, &env);
                env = self.env(&style, parent);
            }
        }
        for pass in 0..2 {
            for f in found.iter() {
                let name = f.declaration.name.as_str();
                if name.starts_with("--") || matches!(name, "font-size") {
                    continue;
                }
                let late = matches!(name, "background-size" | "background-position" | "background-position-x" | "background-position-y" | "background-repeat");
                if late != (pass == 1) {
                    continue;
                }
                if let Some(value) = self.resolve_value(&f.declaration.value, &vars) {
                    if name == "font" {
                        continue;
                    }
                    apply(&mut style, parent, name, &value, &env);
                    if name == "font-size" {
                        env = self.env(&style, parent);
                    }
                }
            }
        }
        if let Some(name) = style.animation.clone() {
            if let Some(end) = self.keyframes.get(&*name) {
                for declaration in end {
                    if let Some(value) = self.resolve_value(&declaration.value, &vars) {
                        apply(&mut style, parent, &declaration.name, &value, &env);
                    }
                }
            }
        }
        self.finish(&mut style, parent);
        Rc::new(style)
    }

    fn resolve_value(&self, value: &str, vars: &Vars) -> Option<String> {
        if value.contains("var(") {
            values::substitute_vars(value, vars)
        } else {
            Some(value.to_string())
        }
    }

    /// Resolves `currentcolor` and the interactions between properties once the cascade is done.
    fn finish(&self, style: &mut Style, parent: &Style) {
        for side in 0..4 {
            if style.border_color[side] == CURRENT {
                style.border_color[side] = style.color;
            }
            if style.border_style[side] == BorderStyle::None {
                style.border[side] = 0.0;
            }
        }
        if style.decoration_color == CURRENT {
            style.decoration_color = style.color;
        }
        if let Some(outline) = &mut style.outline {
            if outline.color == CURRENT {
                outline.color = style.color;
            }
        }
        if style.shadows.iter().any(|s| s.color == CURRENT) {
            let shadows: Vec<Shadow> = style.shadows.iter().map(|s| Shadow { color: if s.color == CURRENT { style.color } else { s.color }, ..*s }).collect();
            style.shadows = Rc::new(shadows);
        }
        let _ = parent;
        // Floats and absolutely positioned boxes are blockified; flex and grid items are handled by their container.
        if (style.float != Float::None || style.is_out_of_flow()) && style.display != Display::None && style.display != Display::Contents {
            style.display = style.display.blockify();
        }
        if style.display == Display::Table && style.float != Float::None {
            style.display = Display::Table;
        }
    }

    fn compute_pseudos(&self, element: &Rc<Style>, matched: &[Matched]) -> PseudoStyles {
        let mut out = PseudoStyles::default();
        for kind in [PseudoElement::Before, PseudoElement::After, PseudoElement::Placeholder] {
            let group: Vec<Matched> = matched.iter().filter(|m| m.pseudo == Some(kind)).copied().collect();
            if group.is_empty() {
                continue;
            }
            let base = Rc::new(element.inherit());
            let style = self.cascade(&base, element, &[], &group, &[]);
            let generated = match kind {
                PseudoElement::Placeholder => Some(style),
                _ => style.content.is_some().then_some(style),
            };
            match kind {
                PseudoElement::Before => out.before = generated,
                PseudoElement::After => out.after = generated,
                PseudoElement::Placeholder => out.placeholder = generated,
            }
        }
        out
    }
}
