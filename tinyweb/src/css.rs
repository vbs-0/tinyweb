//! A CSS parser for the parts of CSS the engine understands, selector matching and the rule index
//! that keeps style resolution from being O(rules x nodes).

use crate::dom::{Dom, NodeId};
use crate::values::{self, split_commas, Env};
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use crate::values::parse_color;

#[derive(Clone, Debug)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

/// An `@font-face` the page declares. The embedder may fetch and install the file.
#[derive(Clone, Debug)]
pub struct FontFace {
    pub family: String,
    pub sources: Vec<String>,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    /// `@import` addresses, in order, as written.
    pub imports: Vec<String>,
    pub font_faces: Vec<FontFace>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Combinator {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Contains,
}

pub struct AttrSel {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
    pub ignore_case: bool,
}

pub enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    /// `:nth-child(an+b)` and friends.
    Nth { a: i32, b: i32, last: bool, of_type: bool },
    Link,
    Root,
    Empty,
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Hover,
    Active,
    Focus,
    FocusWithin,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    PlaceholderShown,
    /// A state that never holds on this page (`:visited`, `:target`, ...).
    Never,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PseudoElement {
    Before,
    After,
    Placeholder,
}

#[derive(Default)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<Pseudo>,
}

pub struct Selector {
    /// Each compound with the combinator that joins it to the one before it.
    pub parts: Vec<(Combinator, Compound)>,
    pub specificity: u32,
    pub pseudo_element: Option<PseudoElement>,
}

/// Interaction state that dynamic pseudo-classes read.
#[derive(Clone, Copy, Default)]
pub struct MatchCx {
    pub hover: Option<NodeId>,
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
}

/// The viewport that media queries are evaluated against.
#[derive(Clone, Copy)]
pub struct Media {
    pub width: i32,
    pub height: i32,
    pub scripting: bool,
}

// ---- lexical helpers ----------------------------------------------------------------------

fn strip_comments(css: &str) -> String {
    if !css.contains("/*") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = match rest[start + 2..].find("*/") {
            Some(end) => &rest[start + 2 + end + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// Index just past the `}` that closes a block whose `{` is at `open`.
fn block_end(css: &[u8], open: usize) -> usize {
    let (mut depth, mut i, mut quote) = (0usize, open, 0u8);
    while i < css.len() {
        let c = css[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    css.len()
}

/// Splits on a separator that is not inside quotes, parentheses or brackets.
pub(crate) fn split_top(text: &str, separator: u8) -> Vec<&str> {
    let (mut parts, mut depth, mut quote, mut start) = (Vec::new(), 0i32, 0u8, 0usize);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' || c == b'[' {
            depth += 1;
        } else if c == b')' || c == b']' {
            depth -= 1;
        } else if c == separator && depth == 0 {
            parts.push(&text[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

pub fn parse_declarations(text: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    for part in split_top(text, b';') {
        let Some((name, value)) = part.split_once(':') else { continue };
        let name = name.trim();
        let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
        let mut value = value.trim();
        let mut important = false;
        if let Some(at) = value.rfind('!') {
            if value[at + 1..].trim().eq_ignore_ascii_case("important") {
                important = true;
                value = value[..at].trim();
            }
        }
        if !name.is_empty() && (!value.is_empty() || name.starts_with("--")) {
            out.push(Declaration { name, value: value.to_string(), important });
        }
    }
    out
}

// ---- media queries and @supports ------------------------------------------------------------

struct MediaParser<'a> {
    words: Vec<&'a str>,
    at: usize,
    media: Media,
}

fn media_words(query: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, None);
    for (i, c) in query.char_indices() {
        match c {
            '(' => {
                if depth == 0 && start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if let Some(s) = start.take() {
                out.push(&query[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(&query[s..]);
    }
    out
}

impl MediaParser<'_> {
    fn or_expr(&mut self) -> bool {
        let mut result = self.and_expr();
        while self.words.get(self.at) == Some(&"or") {
            self.at += 1;
            let right = self.and_expr();
            result = result || right;
        }
        result
    }

    fn and_expr(&mut self) -> bool {
        let mut result = self.not_expr();
        while self.words.get(self.at) == Some(&"and") {
            self.at += 1;
            let right = self.not_expr();
            result = result && right;
        }
        result
    }

    fn not_expr(&mut self) -> bool {
        match self.words.get(self.at).copied() {
            Some("not") => {
                self.at += 1;
                !self.primary()
            }
            Some("only") => {
                self.at += 1;
                self.primary()
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> bool {
        let Some(word) = self.words.get(self.at).copied() else { return true };
        self.at += 1;
        if let Some(inner) = word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
            let inner = inner.trim();
            if inner.starts_with('(') || inner.starts_with("not ") {
                let words = media_words(inner);
                return MediaParser { words, at: 0, media: self.media }.or_expr();
            }
            return feature(inner, &self.media);
        }
        matches!(word, "all" | "screen")
    }
}

fn length_px(text: &str) -> Option<f32> {
    let env = Env { font_size: 16.0, root_font_size: 16.0, parent_font_size: 16.0, viewport: (0.0, 0.0) };
    match values::parse_length(text, &env)? {
        values::Length::Px(v) => Some(v),
        _ => None,
    }
}

fn ratio(text: &str) -> Option<f32> {
    match text.split_once('/') {
        Some((w, h)) => Some(w.trim().parse::<f32>().ok()? / h.trim().parse::<f32>().ok()?),
        None => text.trim().parse::<f32>().ok(),
    }
}

fn feature(text: &str, media: &Media) -> bool {
    let (w, h) = (media.width as f32, media.height as f32);
    let text = text.trim();
    for op in [">=", "<=", ">", "<", "="] {
        if text.contains(op) && !text.contains(':') {
            let parts: Vec<&str> = text.split(op).map(str::trim).collect();
            let value_of = |name: &str| match name {
                "width" => Some(w),
                "height" => Some(h),
                "aspect-ratio" => Some(w / h.max(1.0)),
                _ => None,
            };
            let compare = |left: f32, op: &str, right: f32| match op {
                ">=" => left >= right,
                "<=" => left <= right,
                ">" => left > right,
                "<" => left < right,
                _ => left == right,
            };
            return match parts.as_slice() {
                [name, value] => match (value_of(name), length_px(value)) {
                    (Some(have), Some(want)) => compare(have, op, want),
                    _ => match (length_px(name), value_of(value)) {
                        (Some(want), Some(have)) => compare(want, op, have),
                        _ => false,
                    },
                },
                _ => false,
            };
        }
    }
    // A range like "400px <= width <= 700px" has two operators of the same kind and no colon.
    let Some((name, value)) = text.split_once(':') else {
        return matches!(text, "color" | "hover" | "any-hover" | "pointer" | "any-pointer" | "grid" | "scripting") && (text != "scripting" || media.scripting);
    };
    let (name, value) = (name.trim(), value.trim());
    match name {
        "width" | "device-width" => length_px(value).is_some_and(|v| (w - v).abs() < 0.5),
        "min-width" | "min-device-width" => length_px(value).is_some_and(|v| w >= v),
        "max-width" | "max-device-width" => length_px(value).is_some_and(|v| w <= v),
        "height" | "device-height" => length_px(value).is_some_and(|v| (h - v).abs() < 0.5),
        "min-height" | "min-device-height" => length_px(value).is_some_and(|v| h >= v),
        "max-height" | "max-device-height" => length_px(value).is_some_and(|v| h <= v),
        "aspect-ratio" => ratio(value).is_some_and(|v| ((w / h.max(1.0)) - v).abs() < 0.01),
        "min-aspect-ratio" => ratio(value).is_some_and(|v| w / h.max(1.0) >= v),
        "max-aspect-ratio" => ratio(value).is_some_and(|v| w / h.max(1.0) <= v),
        "orientation" => (value == "landscape") == (w >= h),
        "min-resolution" | "-webkit-min-device-pixel-ratio" | "min--moz-device-pixel-ratio" => value.trim_end_matches("dppx").trim().parse::<f32>().map_or(false, |v| v <= 1.0),
        "max-resolution" | "-webkit-max-device-pixel-ratio" => value.trim_end_matches("dppx").trim().parse::<f32>().map_or(false, |v| v >= 1.0),
        "resolution" | "-webkit-device-pixel-ratio" => value.trim_end_matches("dppx").trim().parse::<f32>().map_or(false, |v| v == 1.0),
        "prefers-color-scheme" => value == "light",
        "prefers-reduced-motion" | "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => value == "no-preference",
        "forced-colors" | "inverted-colors" => value == "none",
        "hover" | "any-hover" => value == "hover",
        "pointer" | "any-pointer" => value == "fine",
        "display-mode" => value == "browser",
        "update" => value == "fast",
        "scripting" => (value == "enabled") == media.scripting,
        "color" => true,
        "min-color" => true,
        "monochrome" | "color-index" => value == "0",
        _ => false,
    }
}

fn media_matches(query: &str, media: &Media) -> bool {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return true;
    }
    split_commas(&query).iter().any(|alternative| {
        let words = media_words(alternative.trim());
        MediaParser { words, at: 0, media: *media }.or_expr()
    })
}

const KNOWN_PROPERTIES: &[&str] = &[
    "display", "position", "float", "clear", "overflow", "overflow-x", "overflow-y", "z-index", "top", "left", "right", "bottom", "inset", "box-sizing", "width", "height",
    "min-width", "max-width", "min-height", "max-height", "margin", "padding", "border", "border-radius", "background", "background-color", "background-image", "color",
    "opacity", "visibility", "font", "font-size", "font-weight", "font-style", "font-family", "line-height", "text-align", "text-decoration", "text-transform",
    "letter-spacing", "word-spacing", "white-space", "vertical-align", "list-style", "flex", "flex-direction", "flex-wrap", "flex-grow", "flex-shrink", "flex-basis",
    "justify-content", "align-items", "align-content", "align-self", "order", "gap", "row-gap", "column-gap", "grid", "grid-template-columns", "grid-template-rows",
    "grid-template-areas", "grid-area", "grid-column", "grid-row", "grid-gap", "place-items", "place-content", "place-self", "justify-items", "justify-self", "box-shadow",
    "transform", "content", "cursor", "pointer-events", "user-select", "object-fit", "aspect-ratio", "table-layout", "border-collapse", "border-spacing", "text-indent",
    "text-overflow", "word-break", "overflow-wrap", "word-wrap", "outline", "resize", "appearance", "transition", "animation", "will-change", "contain", "isolation",
    "mix-blend-mode", "filter", "backdrop-filter", "clip-path", "text-shadow", "inset-inline", "inset-block", "margin-inline", "margin-block", "padding-inline", "padding-block",
];

fn supports_matches(condition: &str) -> bool {
    let condition = condition.trim();
    let lower = condition.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("not ") {
        return !supports_matches(rest);
    }
    if lower.starts_with("selector(") {
        return true;
    }
    for joiner in [" or ", " and "] {
        let parts = split_ws_top(&lower, joiner);
        if parts.len() > 1 {
            return if joiner == " or " { parts.iter().any(|p| supports_matches(p)) } else { parts.iter().all(|p| supports_matches(p)) };
        }
    }
    let inner = lower.trim().strip_prefix('(').and_then(|c| c.strip_suffix(')')).unwrap_or(&lower).trim();
    if inner.starts_with('(') || inner.starts_with("not ") {
        return supports_matches(inner);
    }
    let Some((name, value)) = inner.split_once(':') else { return false };
    let name = name.trim();
    if name.starts_with("--") {
        return true;
    }
    if name.starts_with("-webkit-") || name.starts_with("-moz-") || name.starts_with("-ms-") {
        return false;
    }
    let value = value.trim();
    if name == "display" {
        return matches!(value, "grid" | "flex" | "block" | "inline" | "inline-block" | "none" | "table" | "contents" | "flow-root" | "inline-flex" | "inline-grid" | "list-item");
    }
    if name == "position" {
        return matches!(value, "sticky" | "static" | "relative" | "absolute" | "fixed");
    }
    KNOWN_PROPERTIES.contains(&name)
}

fn split_ws_top<'a>(text: &'a str, joiner: &str) -> Vec<&'a str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0i32, 0usize);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && text[i..].starts_with(joiner) => {
                parts.push(&text[start..i]);
                i += joiner.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

// ---- stylesheet parsing -----------------------------------------------------------------------

pub fn parse_stylesheet(css: &str, media: &Media) -> Stylesheet {
    let mut sheet = Stylesheet::default();
    parse_into(&strip_comments(css), media, &mut sheet, 0);
    sheet
}

fn parse_into(css: &str, media: &Media, sheet: &mut Stylesheet, depth: u8) {
    let bytes = css.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if css[i..].starts_with("<!--") {
            i += 4;
            continue;
        }
        if css[i..].starts_with("-->") {
            i += 3;
            continue;
        }
        let open = find_outside_strings(bytes, i, b'{');
        let semi = find_outside_strings(bytes, i, b';');
        if bytes[i] == b'@' {
            match (open, semi) {
                (Some(open), semi) if semi.is_none_or(|semi| open < semi) => {
                    let end = block_end(bytes, open);
                    let prelude = css[i..open].trim();
                    let body = &css[open + 1..end.saturating_sub(1).max(open + 1)];
                    let lower = prelude.to_ascii_lowercase();
                    if depth < 8 {
                        if let Some(query) = lower.strip_prefix("@media") {
                            if media_matches(query, media) {
                                parse_into(body, media, sheet, depth + 1);
                            }
                        } else if let Some(condition) = lower.strip_prefix("@supports") {
                            if supports_matches(condition) {
                                parse_into(body, media, sheet, depth + 1);
                            }
                        } else if lower.starts_with("@layer") || lower.starts_with("@scope") {
                            parse_into(body, media, sheet, depth + 1);
                        } else if lower.starts_with("@font-face") {
                            let declarations = parse_declarations(body);
                            let get = |name: &str| declarations.iter().find(|d| d.name == name).map(|d| d.value.as_str());
                            if let (Some(family), Some(src)) = (get("font-family"), get("src")) {
                                let sources: Vec<String> = split_commas(src).into_iter().filter_map(|part| values::tokens(part).into_iter().find_map(values::parse_url)).collect();
                                let weight = get("font-weight").unwrap_or("normal");
                                sheet.font_faces.push(FontFace {
                                    family: family.trim().trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase(),
                                    sources,
                                    bold: weight == "bold" || weight.parse::<u32>().is_ok_and(|w| w >= 600),
                                    italic: get("font-style").is_some_and(|s| s != "normal"),
                                });
                            }
                        }
                    }
                    i = end;
                }
                (_, Some(semi)) => {
                    let statement = css[i..semi].trim();
                    if statement.len() >= 7 && statement[..7].eq_ignore_ascii_case("@import") {
                        let rest = statement[7..].trim();
                        let (target, query) = if rest.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("url(")) {
                            match rest.find(')') {
                                Some(end) => (&rest[..=end], rest[end + 1..].trim()),
                                None => (rest, ""),
                            }
                        } else if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                            match rest[1..].find(quote) {
                                Some(end) => (&rest[..end + 2], rest[end + 2..].trim()),
                                None => (rest, ""),
                            }
                        } else {
                            (rest, "")
                        };
                        let query: String = media_words(query).into_iter().filter(|w| !w.starts_with("layer") && !w.starts_with("supports")).collect::<Vec<_>>().join(" ");
                        let address = values::parse_url(target).unwrap_or_else(|| target.trim_matches(|c| c == '"' || c == '\'').to_string());
                        if !address.is_empty() && media_matches(&query, media) && sheet.imports.len() < 16 {
                            sheet.imports.push(address);
                        }
                    }
                    i = semi + 1;
                }
                _ => break,
            }
            continue;
        }
        let Some(open) = open else { break };
        let end = block_end(bytes, open);
        let selectors = parse_selector_list(&css[i..open]);
        let declarations = parse_declarations(&css[open + 1..end.saturating_sub(1).max(open + 1)]);
        if !selectors.is_empty() && !declarations.is_empty() {
            sheet.rules.push(Rule { selectors, declarations });
        }
        i = end;
    }
}

fn find_outside_strings(bytes: &[u8], from: usize, wanted: u8) -> Option<usize> {
    let (mut quote, mut depth, mut i) = (0u8, 0i32, from);
    while i < bytes.len() {
        let c = bytes[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
        } else if c == wanted && depth <= 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

// ---- selectors --------------------------------------------------------------------------------

pub fn parse_selector_list(text: &str) -> Vec<Selector> {
    split_top(text, b',').into_iter().filter_map(|part| parse_selector(part.trim())).collect()
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte >= 0x80 || byte == b'\\'
}

/// Reads an identifier starting at `*i`, decoding `\` escapes (`md\:flex`, `\31 0`).
fn read_ident(text: &str, i: &mut usize) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    while *i < bytes.len() && is_ident(bytes[*i]) {
        if bytes[*i] == b'\\' {
            *i += 1;
            let hex_start = *i;
            while *i < bytes.len() && bytes[*i].is_ascii_hexdigit() && *i - hex_start < 6 {
                *i += 1;
            }
            if *i > hex_start {
                let code = u32::from_str_radix(&text[hex_start..*i], 16).unwrap_or(0xfffd);
                out.push(char::from_u32(code).filter(|&c| c != '\0').unwrap_or('\u{fffd}'));
                if bytes.get(*i).is_some_and(|b| b.is_ascii_whitespace()) {
                    *i += 1;
                }
            } else if let Some(c) = text[*i..].chars().next() {
                out.push(c);
                *i += c.len_utf8();
            }
        } else {
            let c = text[*i..].chars().next().unwrap();
            out.push(c);
            *i += c.len_utf8();
        }
    }
    out
}

fn parse_nth(text: &str) -> Option<(i32, i32)> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match text.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    match text.find('n') {
        Some(n) => {
            let a = match &text[..n] {
                "" | "+" => 1,
                "-" => -1,
                digits => digits.parse().ok()?,
            };
            let b = match &text[n + 1..] {
                "" => 0,
                digits => digits.trim_start_matches('+').parse().ok()?,
            };
            Some((a, b))
        }
        None => Some((0, text.parse().ok()?)),
    }
}

/// Specificity of the most specific selector in a list.
fn max_specificity(list: &[Selector]) -> u32 {
    list.iter().map(|s| s.specificity).max().unwrap_or(0)
}

fn parse_selector(text: &str) -> Option<Selector> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut parts: Vec<(Combinator, Compound)> = Vec::new();
    let mut combinator = Combinator::Descendant;
    let mut i = 0;
    let mut specificity = 0u32;
    let mut pseudo_element = None;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || matches!(bytes[i], b'>' | b'+' | b'~')) {
            match bytes[i] {
                b'>' => combinator = Combinator::Child,
                b'+' => combinator = Combinator::Adjacent,
                b'~' => combinator = Combinator::Sibling,
                _ => {}
            }
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if pseudo_element.is_some() {
            return None;
        }
        let mut compound = Compound::default();
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'>' | b'+' | b'~') {
            match bytes[i] {
                b'*' => i += 1,
                b'.' | b'#' => {
                    let kind = bytes[i];
                    i += 1;
                    let name = read_ident(text, &mut i);
                    if name.is_empty() {
                        return None;
                    }
                    if kind == b'.' {
                        compound.classes.push(name);
                        specificity += 100;
                    } else {
                        compound.id = Some(name);
                        specificity += 10_000;
                    }
                }
                b'[' => {
                    let mut end = i + 1;
                    let mut quote = 0u8;
                    while end < bytes.len() && (quote != 0 || bytes[end] != b']') {
                        if quote != 0 {
                            if bytes[end] == quote {
                                quote = 0;
                            }
                        } else if bytes[end] == b'"' || bytes[end] == b'\'' {
                            quote = bytes[end];
                        }
                        end += 1;
                    }
                    if end >= bytes.len() {
                        return None;
                    }
                    let mut inner = text[i + 1..end].trim();
                    let mut ignore_case = false;
                    if let Some(stripped) = inner.strip_suffix(" i").or_else(|| inner.strip_suffix(" I")) {
                        inner = stripped.trim_end();
                        ignore_case = true;
                    }
                    let (name, op, value) = if let Some(at) = inner.find('=') {
                        let (op, name_end) = match inner.as_bytes().get(at.wrapping_sub(1)) {
                            Some(b'~') => (AttrOp::Includes, at - 1),
                            Some(b'|') => (AttrOp::DashMatch, at - 1),
                            Some(b'^') => (AttrOp::Prefix, at - 1),
                            Some(b'$') => (AttrOp::Suffix, at - 1),
                            Some(b'*') => (AttrOp::Contains, at - 1),
                            _ => (AttrOp::Equals, at),
                        };
                        let value = inner[at + 1..].trim().trim_matches(|c| c == '"' || c == '\'').to_string();
                        (inner[..name_end].trim().to_ascii_lowercase(), op, value)
                    } else {
                        (inner.trim().to_ascii_lowercase(), AttrOp::Exists, String::new())
                    };
                    compound.attrs.push(AttrSel { name, op, value, ignore_case });
                    specificity += 100;
                    i = end + 1;
                }
                b':' => {
                    let double = bytes.get(i + 1) == Some(&b':');
                    i += if double { 2 } else { 1 };
                    let name = read_ident(text, &mut i).to_ascii_lowercase();
                    let mut args: Option<&str> = None;
                    if bytes.get(i) == Some(&b'(') {
                        let mut depth = 0;
                        let open = i;
                        while i < bytes.len() {
                            match bytes[i] {
                                b'(' => depth += 1,
                                b')' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                        if i >= bytes.len() {
                            return None;
                        }
                        args = Some(&text[open + 1..i]);
                        i += 1;
                    }
                    if double || matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter") {
                        pseudo_element = Some(match name.as_str() {
                            "before" => PseudoElement::Before,
                            "after" => PseudoElement::After,
                            "placeholder" | "-webkit-input-placeholder" | "-moz-placeholder" => PseudoElement::Placeholder,
                            _ => return None,
                        });
                        continue;
                    }
                    let pseudo = match (name.as_str(), args) {
                        ("first-child", None) => Pseudo::FirstChild,
                        ("last-child", None) => Pseudo::LastChild,
                        ("only-child", None) => Pseudo::OnlyChild,
                        ("first-of-type", None) => Pseudo::FirstOfType,
                        ("last-of-type", None) => Pseudo::LastOfType,
                        ("only-of-type", None) => Pseudo::OnlyOfType,
                        ("nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type", Some(args)) => {
                            let args = args.split(" of ").next().unwrap_or(args);
                            let (a, b) = parse_nth(args)?;
                            Pseudo::Nth { a, b, last: name.contains("last"), of_type: name.ends_with("of-type") }
                        }
                        ("link" | "any-link", None) => Pseudo::Link,
                        ("root", None) => Pseudo::Root,
                        ("empty", None) => Pseudo::Empty,
                        ("hover", None) => Pseudo::Hover,
                        ("active", None) => Pseudo::Active,
                        ("focus" | "focus-visible", None) => Pseudo::Focus,
                        ("focus-within", None) => Pseudo::FocusWithin,
                        ("checked", None) => Pseudo::Checked,
                        ("disabled", None) => Pseudo::Disabled,
                        ("enabled", None) => Pseudo::Enabled,
                        ("required", None) => Pseudo::Required,
                        ("optional", None) => Pseudo::Optional,
                        ("read-only", None) => Pseudo::ReadOnly,
                        ("placeholder-shown", None) => Pseudo::PlaceholderShown,
                        ("not", Some(args)) => {
                            let list = parse_selector_list(args);
                            if list.is_empty() {
                                return None;
                            }
                            specificity += max_specificity(&list);
                            compound.pseudos.push(Pseudo::Not(list));
                            continue;
                        }
                        ("is" | "matches" | "-webkit-any" | "-moz-any" | "where", Some(args)) => {
                            let list = parse_selector_list(args);
                            if list.is_empty() {
                                return None;
                            }
                            if name != "where" {
                                specificity += max_specificity(&list);
                            }
                            compound.pseudos.push(Pseudo::Is(list));
                            continue;
                        }
                        ("has" | "host" | "host-context" | "slotted" | "global", _) => return None,
                        ("lang" | "dir" | "visited" | "target" | "target-within" | "defined" | "indeterminate" | "valid" | "invalid" | "in-range" | "out-of-range" | "user-invalid" | "user-valid" | "fullscreen" | "playing" | "paused" | "scope" | "local-link", _) => Pseudo::Never,
                        (n, _) if n.starts_with('-') => return None,
                        _ => Pseudo::Never,
                    };
                    compound.pseudos.push(pseudo);
                    specificity += 100;
                }
                b'&' => return None,
                byte if is_ident(byte) => {
                    let name = read_ident(text, &mut i);
                    compound.tag = Some(name.to_ascii_lowercase());
                    specificity += 1;
                }
                _ => return None,
            }
        }
        if i == start {
            return None;
        }
        parts.push((combinator, compound));
        combinator = Combinator::Descendant;
    }
    if parts.is_empty() {
        None
    } else {
        Some(Selector { parts, specificity, pseudo_element })
    }
}

// ---- matching ---------------------------------------------------------------------------------

fn element_parent(dom: &Dom, node: NodeId) -> Option<NodeId> {
    dom.nodes[node].parent.filter(|&parent| dom.is_element(parent))
}

fn previous_sibling(dom: &Dom, node: NodeId) -> Option<NodeId> {
    let parent = dom.nodes[node].parent?;
    let siblings = &dom.nodes[parent].children;
    let at = siblings.iter().position(|&s| s == node)?;
    siblings[..at].iter().rev().copied().find(|&s| dom.is_element(s))
}

fn sibling_position(dom: &Dom, node: NodeId, last: bool, of_type: bool) -> Option<i32> {
    let parent = dom.nodes[node].parent?;
    let tag = dom.tag(node);
    let same = |s: &&NodeId| dom.is_element(**s) && (!of_type || dom.tag(**s) == tag);
    let siblings = &dom.nodes[parent].children;
    let position = if last {
        siblings.iter().rev().filter(same).position(|&s| s == node)?
    } else {
        siblings.iter().filter(same).position(|&s| s == node)?
    };
    Some(position as i32 + 1)
}

fn is_form_control(tag: &str) -> bool {
    matches!(tag, "input" | "button" | "select" | "textarea" | "fieldset" | "optgroup" | "option")
}

fn text_input(dom: &Dom, node: NodeId) -> bool {
    match dom.tag(node) {
        Some("textarea") => true,
        Some("input") => !matches!(dom.attr(node, "type").map(|t| t.to_ascii_lowercase()).as_deref(), Some("checkbox" | "radio" | "submit" | "button" | "reset" | "hidden" | "image" | "file" | "range" | "color")),
        _ => false,
    }
}

fn pseudo_matches(dom: &Dom, node: NodeId, pseudo: &Pseudo, cx: &MatchCx) -> bool {
    match pseudo {
        Pseudo::FirstChild => sibling_position(dom, node, false, false) == Some(1),
        Pseudo::LastChild => sibling_position(dom, node, true, false) == Some(1),
        Pseudo::OnlyChild => sibling_position(dom, node, false, false) == Some(1) && sibling_position(dom, node, true, false) == Some(1),
        Pseudo::FirstOfType => sibling_position(dom, node, false, true) == Some(1),
        Pseudo::LastOfType => sibling_position(dom, node, true, true) == Some(1),
        Pseudo::OnlyOfType => sibling_position(dom, node, false, true) == Some(1) && sibling_position(dom, node, true, true) == Some(1),
        Pseudo::Nth { a, b, last, of_type } => match sibling_position(dom, node, *last, *of_type) {
            Some(position) => {
                if *a == 0 {
                    position == *b
                } else {
                    let n = position - b;
                    n % a == 0 && n / a >= 0
                }
            }
            None => false,
        },
        Pseudo::Link => matches!(dom.tag(node), Some("a" | "area")) && dom.attr(node, "href").is_some(),
        Pseudo::Root => dom.tag(node) == Some("html"),
        Pseudo::Empty => dom.nodes[node].children.iter().all(|&c| match &dom.nodes[c].kind {
            crate::dom::NodeKind::Comment(_) => true,
            crate::dom::NodeKind::Text(t) => t.is_empty(),
            _ => false,
        }),
        Pseudo::Not(list) => !list.iter().any(|s| matches_with(dom, node, s, cx)),
        Pseudo::Is(list) => list.iter().any(|s| matches_with(dom, node, s, cx)),
        Pseudo::Hover => cx.hover.is_some_and(|h| dom.contains(node, h)),
        Pseudo::Active => cx.active.is_some_and(|a| dom.contains(node, a)),
        Pseudo::Focus => cx.focus == Some(node),
        Pseudo::FocusWithin => cx.focus.is_some_and(|f| dom.contains(node, f)),
        Pseudo::Checked => match dom.tag(node) {
            Some("input") => dom.attr(node, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")) && dom.checked(node),
            Some("option") => dom.checked(node),
            _ => false,
        },
        Pseudo::Disabled => dom.tag(node).is_some_and(is_form_control) && (dom.has_attr(node, "disabled") || disabled_by_fieldset(dom, node)),
        Pseudo::Enabled => dom.tag(node).is_some_and(is_form_control) && !(dom.has_attr(node, "disabled") || disabled_by_fieldset(dom, node)),
        Pseudo::Required => dom.has_attr(node, "required") && dom.tag(node).is_some_and(is_form_control),
        Pseudo::Optional => !dom.has_attr(node, "required") && dom.tag(node).is_some_and(is_form_control),
        Pseudo::ReadOnly => !(text_input(dom, node) && !dom.has_attr(node, "readonly") && !dom.has_attr(node, "disabled")),
        Pseudo::PlaceholderShown => text_input(dom, node) && dom.has_attr(node, "placeholder") && dom.value(node).is_empty(),
        Pseudo::Never => false,
    }
}

fn disabled_by_fieldset(dom: &Dom, node: NodeId) -> bool {
    let mut up = dom.nodes[node].parent;
    while let Some(id) = up {
        if dom.tag(id) == Some("fieldset") && dom.has_attr(id, "disabled") {
            return true;
        }
        up = dom.nodes[id].parent;
    }
    false
}

fn attr_matches(value: &str, attr: &AttrSel) -> bool {
    let eq = |a: &str, b: &str| if attr.ignore_case { a.eq_ignore_ascii_case(b) } else { a == b };
    match attr.op {
        AttrOp::Exists => true,
        AttrOp::Equals => eq(value, &attr.value),
        AttrOp::Includes => value.split_ascii_whitespace().any(|v| eq(v, &attr.value)),
        AttrOp::DashMatch => eq(value, &attr.value) || (value.len() > attr.value.len() && eq(&value[..attr.value.len()], &attr.value) && value.as_bytes()[attr.value.len()] == b'-'),
        AttrOp::Prefix => !attr.value.is_empty() && value.len() >= attr.value.len() && eq(&value[..attr.value.len()], &attr.value),
        AttrOp::Suffix => !attr.value.is_empty() && value.len() >= attr.value.len() && eq(&value[value.len() - attr.value.len()..], &attr.value),
        AttrOp::Contains => !attr.value.is_empty() && if attr.ignore_case { value.to_ascii_lowercase().contains(&attr.value.to_ascii_lowercase()) } else { value.contains(attr.value.as_str()) },
    }
}

fn compound_matches(dom: &Dom, node: NodeId, compound: &Compound, cx: &MatchCx) -> bool {
    if let Some(tag) = &compound.tag {
        if dom.tag(node) != Some(tag.as_str()) {
            return false;
        }
    }
    if let Some(id) = &compound.id {
        if dom.attr(node, "id") != Some(id.as_str()) {
            return false;
        }
    }
    if !compound.classes.is_empty() {
        let Some(classes) = dom.attr(node, "class") else { return false };
        if !compound.classes.iter().all(|wanted| classes.split_ascii_whitespace().any(|have| have == wanted)) {
            return false;
        }
    }
    for attr in &compound.attrs {
        let Some(value) = dom.attr(node, &attr.name) else { return false };
        if !attr_matches(value, attr) {
            return false;
        }
    }
    compound.pseudos.iter().all(|pseudo| pseudo_matches(dom, node, pseudo, cx))
}

fn match_from(dom: &Dom, node: NodeId, parts: &[(Combinator, Compound)], index: usize, cx: &MatchCx) -> bool {
    if !compound_matches(dom, node, &parts[index].1, cx) {
        return false;
    }
    if index == 0 {
        return true;
    }
    match parts[index].0 {
        Combinator::Child => element_parent(dom, node).is_some_and(|parent| match_from(dom, parent, parts, index - 1, cx)),
        Combinator::Descendant => {
            let mut up = element_parent(dom, node);
            while let Some(ancestor) = up {
                if match_from(dom, ancestor, parts, index - 1, cx) {
                    return true;
                }
                up = element_parent(dom, ancestor);
            }
            false
        }
        Combinator::Adjacent => previous_sibling(dom, node).is_some_and(|prev| match_from(dom, prev, parts, index - 1, cx)),
        Combinator::Sibling => {
            let mut prev = previous_sibling(dom, node);
            while let Some(sibling) = prev {
                if match_from(dom, sibling, parts, index - 1, cx) {
                    return true;
                }
                prev = previous_sibling(dom, sibling);
            }
            false
        }
    }
}

pub fn matches_with(dom: &Dom, node: NodeId, selector: &Selector, cx: &MatchCx) -> bool {
    dom.is_element(node) && match_from(dom, node, &selector.parts, selector.parts.len() - 1, cx)
}

pub fn matches(dom: &Dom, node: NodeId, selector: &Selector) -> bool {
    matches_with(dom, node, selector, &MatchCx::default())
}

/// The first element at or below `root` (excluding `root`) that matches any selector in the list.
pub fn query_selector(dom: &Dom, root: NodeId, selectors: &str, cx: &MatchCx) -> Option<NodeId> {
    let list = parse_selector_list(selectors);
    dom.descendants(root).into_iter().find(|&n| list.iter().any(|s| s.pseudo_element.is_none() && matches_with(dom, n, s, cx)))
}

pub fn query_selector_all(dom: &Dom, root: NodeId, selectors: &str, cx: &MatchCx) -> Vec<NodeId> {
    let list = parse_selector_list(selectors);
    dom.descendants(root).into_iter().filter(|&n| list.iter().any(|s| s.pseudo_element.is_none() && matches_with(dom, n, s, cx))).collect()
}

/// The nearest inclusive ancestor of `node` that matches the selectors.
pub fn closest(dom: &Dom, node: NodeId, selectors: &str, cx: &MatchCx) -> Option<NodeId> {
    let list = parse_selector_list(selectors);
    let mut up = Some(node);
    while let Some(id) = up {
        if list.iter().any(|s| s.pseudo_element.is_none() && matches_with(dom, id, s, cx)) {
            return Some(id);
        }
        up = dom.nodes[id].parent;
    }
    None
}

// ---- the rule index ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Entry {
    sheet: u16,
    rule: u32,
    selector: u16,
}

/// A rule that matched an element, with the specificity of its best selector.
#[derive(Clone, Copy)]
pub struct Matched {
    pub sheet: u16,
    pub rule: u32,
    pub specificity: u32,
    pub pseudo: Option<PseudoElement>,
}

#[derive(Default)]
pub struct RuleIndex {
    by_id: BTreeMap<String, Vec<Entry>>,
    by_class: BTreeMap<String, Vec<Entry>>,
    by_tag: BTreeMap<String, Vec<Entry>>,
    universal: Vec<Entry>,
    /// Some selector targets `::before`, `::after` or `::placeholder`.
    pub has_pseudo_elements: bool,
    /// Some selector reads hover, active or focus state.
    pub dynamic: bool,
    /// Some selector depends on position among siblings (`:first-child`, `+`, `~`, `:nth-*`, `:empty`).
    pub structural: bool,
    /// The simple requirements of every compound that reads hover, active or focus state. A node
    /// whose tag, id and classes match none of them can never change style when the pointer moves,
    /// so restyling can stop at its nearest matching ancestor.
    dynamic_subjects: Vec<DynamicSubject>,
    /// A hover-reading compound sits left of a `+`/`~` combinator, so the element a hover change
    /// restyles can be a sibling of the hovered one, outside its subtree.
    pub hover_sibling: bool,
    pub active_sibling: bool,
    pub focus_sibling: bool,
}

/// Which interaction state a dynamic compound reads: a hover change cannot alter the match of
/// a `:focus` selector, so restyling after one only considers compounds of the same state. This
/// is what keeps a stylesheet with a bare `:focus` rule (Wikipedia ships one) from making every
/// element a restyle candidate on hover.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DynamicState {
    Hover,
    Active,
    Focus,
}

/// What a dynamic compound (`.card:hover`, `a:hover`, `#nav:hover`) requires of an element.
pub struct DynamicSubject {
    state: DynamicState,
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

impl DynamicSubject {
    fn matches(&self, dom: &Dom, node: NodeId) -> bool {
        if let Some(tag) = &self.tag {
            if dom.tag(node) != Some(tag.as_str()) {
                return false;
            }
        }
        if let Some(id) = &self.id {
            if dom.attr(node, "id") != Some(id.as_str()) {
                return false;
            }
        }
        if !self.classes.is_empty() {
            let classes = dom.attr(node, "class").unwrap_or("");
            if !self.classes.iter().all(|c| classes.split_ascii_whitespace().any(|have| have == c)) {
                return false;
            }
        }
        true
    }
}

fn compound_flags(compound: &Compound, index: &mut RuleIndex) {
    for pseudo in &compound.pseudos {
        match pseudo {
            Pseudo::Hover | Pseudo::Active | Pseudo::Focus | Pseudo::FocusWithin => {
                if !index.dynamic {
                    index.dynamic = true;
                }
                let state = match pseudo {
                    Pseudo::Hover => DynamicState::Hover,
                    Pseudo::Active => DynamicState::Active,
                    _ => DynamicState::Focus,
                };
                if !index.dynamic_subjects.iter().any(|s| s.state == state && s.tag == compound.tag && s.id == compound.id && s.classes == compound.classes) {
                    index.dynamic_subjects.push(DynamicSubject { state, tag: compound.tag.clone(), id: compound.id.clone(), classes: compound.classes.clone() });
                }
            }
            Pseudo::FirstChild | Pseudo::LastChild | Pseudo::OnlyChild | Pseudo::FirstOfType | Pseudo::LastOfType | Pseudo::OnlyOfType | Pseudo::Nth { .. } | Pseudo::Empty => index.structural = true,
            Pseudo::Not(list) | Pseudo::Is(list) => {
                for selector in list {
                    for (_, c) in &selector.parts {
                        compound_flags(c, index);
                    }
                }
            }
            Pseudo::Checked | Pseudo::Disabled | Pseudo::Enabled | Pseudo::PlaceholderShown | Pseudo::Required | Pseudo::Optional | Pseudo::ReadOnly => index.structural = true,
            _ => {}
        }
    }
}

impl RuleIndex {
    /// Indexes every rule of `sheets` (the first is the user agent sheet) by the id, class or tag of
    /// the rightmost compound of each selector.
    pub fn build(sheets: &[Stylesheet]) -> RuleIndex {
        let mut index = RuleIndex::default();
        for (si, sheet) in sheets.iter().enumerate() {
            for (ri, rule) in sheet.rules.iter().enumerate() {
                for (xi, selector) in rule.selectors.iter().enumerate() {
                    let entry = Entry { sheet: si as u16, rule: ri as u32, selector: xi as u16 };
                    if selector.pseudo_element.is_some() {
                        index.has_pseudo_elements = true;
                    }
                    for (n, (combinator, compound)) in selector.parts.iter().enumerate() {
                        compound_flags(compound, &mut index);
                        if n > 0 && matches!(combinator, Combinator::Adjacent | Combinator::Sibling) {
                            index.structural = true;
                            // The compound left of a sibling combinator restyles elements outside
                            // its own subtree when its state flips.
                            let left = &selector.parts[n - 1].1;
                            if left.pseudos.iter().any(|p| matches!(p, Pseudo::Hover)) {
                                index.hover_sibling = true;
                            }
                            if left.pseudos.iter().any(|p| matches!(p, Pseudo::Active)) {
                                index.active_sibling = true;
                            }
                            if left.pseudos.iter().any(|p| matches!(p, Pseudo::Focus | Pseudo::FocusWithin)) {
                                index.focus_sibling = true;
                            }
                        }
                    }
                    let key = &selector.parts[selector.parts.len() - 1].1;
                    if let Some(id) = &key.id {
                        index.by_id.entry(id.clone()).or_default().push(entry);
                    } else if let Some(class) = key.classes.first() {
                        index.by_class.entry(class.clone()).or_default().push(entry);
                    } else if let Some(tag) = &key.tag {
                        index.by_tag.entry(tag.clone()).or_default().push(entry);
                    } else {
                        index.universal.push(entry);
                    }
                }
            }
        }
        index
    }

    /// Every rule that matches `node`, best selector per rule, in no particular order. Rules for
    /// pseudo-elements carry their `pseudo`.
    /// Whether a change of `state` (hover, active or focus) could restyle this element itself.
    pub fn dynamic_candidate(&self, dom: &Dom, node: NodeId, state: DynamicState) -> bool {
        dom.tag(node).is_some() && self.dynamic_subjects.iter().any(|s| s.state == state && s.matches(dom, node))
    }

    /// Whether a change of `state` can restyle siblings of the element whose state flipped.
    pub fn dynamic_sibling(&self, state: DynamicState) -> bool {
        match state {
            DynamicState::Hover => self.hover_sibling,
            DynamicState::Active => self.active_sibling,
            DynamicState::Focus => self.focus_sibling,
        }
    }

    pub fn collect(&self, sheets: &[Stylesheet], dom: &Dom, node: NodeId, cx: &MatchCx, out: &mut Vec<Matched>) {
        out.clear();
        let mut visit = |list: &Vec<Entry>, out: &mut Vec<Matched>| {
            for entry in list {
                let rule = &sheets[entry.sheet as usize].rules[entry.rule as usize];
                let selector = &rule.selectors[entry.selector as usize];
                if match_from(dom, node, &selector.parts, selector.parts.len() - 1, cx) {
                    out.push(Matched { sheet: entry.sheet, rule: entry.rule, specificity: selector.specificity, pseudo: selector.pseudo_element });
                }
            }
        };
        if let Some(id) = dom.attr(node, "id") {
            if let Some(list) = self.by_id.get(id) {
                visit(list, out);
            }
        }
        if let Some(classes) = dom.attr(node, "class") {
            for class in classes.split_ascii_whitespace() {
                if let Some(list) = self.by_class.get(class) {
                    visit(list, out);
                }
            }
        }
        if let Some(tag) = dom.tag(node) {
            if let Some(list) = self.by_tag.get(tag) {
                visit(list, out);
            }
        }
        visit(&self.universal, out);
        // One entry per rule and pseudo-element: keep the most specific selector.
        out.sort_by_key(|m| (m.sheet, m.rule, m.pseudo.map_or(0u8, |p| p as u8 + 1), core::cmp::Reverse(m.specificity)));
        out.dedup_by(|b, a| a.sheet == b.sheet && a.rule == b.rule && a.pseudo == b.pseudo);
    }
}
