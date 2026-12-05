//! CSS value parsing shared by the cascade: lengths with `calc()`, colours, shadows, gradients,
//! `url()` and `var()` substitution.

use crate::colors;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Everything a length can be relative to.
#[derive(Clone, Copy, Debug)]
pub struct Env {
    pub font_size: f32,
    pub root_font_size: f32,
    pub parent_font_size: f32,
    pub viewport: (f32, f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Length {
    Auto,
    Px(f32),
    Percent(f32),
    /// `calc(pct% + px)`.
    Calc { pct: f32, px: f32 },
    /// `min(pct%, px)`.
    Min { pct: f32, px: f32 },
    /// `max(pct%, px)`.
    Max { pct: f32, px: f32 },
    MinContent,
    MaxContent,
    FitContent,
}

impl Length {
    /// Pixels against a percentage base; `None` for `auto` and the content keywords.
    pub fn resolve(self, base: i32) -> Option<i32> {
        let base = base as f32;
        let value = match self {
            Length::Px(v) => v,
            Length::Percent(p) => base * p / 100.0,
            Length::Calc { pct, px } => base * pct / 100.0 + px,
            Length::Min { pct, px } => (base * pct / 100.0).min(px),
            Length::Max { pct, px } => (base * pct / 100.0).max(px),
            _ => return None,
        };
        Some(if value >= 0.0 { (value + 0.5) as i32 } else { (value - 0.5) as i32 })
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Length::Auto)
    }

    /// True if the value depends on the containing block (a percentage somewhere).
    pub fn has_percent(self) -> bool {
        matches!(self, Length::Percent(_) | Length::Calc { .. } | Length::Min { .. } | Length::Max { .. })
    }

    pub fn is_content_keyword(self) -> bool {
        matches!(self, Length::MinContent | Length::MaxContent | Length::FitContent)
    }
}

/// `0xAARRGGBB`, with alpha 0 meaning "paint nothing".
pub type Color = u32;

/// The `currentcolor` placeholder: resolved against `color` once the cascade is done.
pub const CURRENT: Color = 1;

// ---- tokens ------------------------------------------------------------------------------

/// Splits on whitespace that is not inside parentheses or quotes.
pub fn tokens(value: &str) -> Vec<&str> {
    let (mut out, mut depth, mut quote, mut start) = (Vec::new(), 0i32, '\0', None);
    for (i, c) in value.char_indices() {
        if quote != '\0' {
            if c == quote {
                quote = '\0';
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = c;
                if start.is_none() {
                    start = Some(i);
                }
                continue;
            }
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if let Some(s) = start.take() {
                out.push(&value[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(&value[s..]);
    }
    out
}

/// Splits on commas that are not inside parentheses or quotes.
pub fn split_commas(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut quote, mut start) = (Vec::new(), 0i32, '\0', 0usize);
    for (i, c) in text.char_indices() {
        if quote != '\0' {
            if c == quote {
                quote = '\0';
            }
        } else if c == '"' || c == '\'' {
            quote = c;
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        } else if c == ',' && depth == 0 {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The inside of `name( ... )` when `value` is exactly one such call.
pub fn function_args<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let value = value.trim();
    let rest = value.get(..name.len()).filter(|head| head.eq_ignore_ascii_case(name))?;
    let rest = value[rest.len()..].trim_start().strip_prefix('(')?;
    rest.strip_suffix(')')
}

/// The address inside `url(...)`, quoted or not.
pub fn parse_url(value: &str) -> Option<String> {
    let inner = function_args(value, "url")?.trim();
    let inner = inner.trim_matches(|c| c == '"' || c == '\'');
    Some(inner.replace("\\(", "(").replace("\\)", ")"))
}

// ---- lengths -----------------------------------------------------------------------------

fn number_unit(token: &str) -> Option<(f32, &str)> {
    let end = token
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) || ((c == 'e' || c == 'E') && token[i + 1..].starts_with(|n: char| n.is_ascii_digit() || n == '-'))))
        .map_or(token.len(), |(i, _)| i);
    let number = token[..end].parse::<f32>().ok()?;
    Some((number, &token[end..]))
}

fn unit_to_px(number: f32, unit: &str, env: &Env) -> Option<f32> {
    Some(match unit.to_ascii_lowercase().as_str() {
        "" | "px" => number,
        "rem" => number * env.root_font_size,
        "em" => number * env.font_size,
        "ex" => number * env.font_size / 2.0,
        "ch" => number * env.font_size * 0.6,
        "lh" => number * env.font_size * 1.2,
        "pt" => number * 4.0 / 3.0,
        "pc" => number * 16.0,
        "cm" => number * 96.0 / 2.54,
        "mm" => number * 96.0 / 25.4,
        "q" => number * 96.0 / 101.6,
        "in" => number * 96.0,
        "vw" | "dvw" | "svw" | "lvw" => number * env.viewport.0 / 100.0,
        "vh" | "dvh" | "svh" | "lvh" => number * env.viewport.1 / 100.0,
        "vmin" | "dvmin" | "svmin" | "lvmin" => number * env.viewport.0.min(env.viewport.1) / 100.0,
        "vmax" | "dvmax" | "svmax" | "lvmax" => number * env.viewport.0.max(env.viewport.1) / 100.0,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct Val {
    pct: f32,
    px: f32,
    /// A bare number (usable as a multiplier).
    num: bool,
    /// 0 linear, 1 `min(pct%, px)`, 2 `max(pct%, px)`.
    special: u8,
}

struct Calc<'a> {
    text: &'a [u8],
    at: usize,
    env: &'a Env,
    depth: u8,
}

impl Calc<'_> {
    fn skip(&mut self) {
        while self.at < self.text.len() && self.text[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn expr(&mut self) -> Option<Val> {
        let mut left = self.term()?;
        loop {
            self.skip();
            let Some(&op) = self.text.get(self.at) else { return Some(left) };
            if op != b'+' && op != b'-' {
                return Some(left);
            }
            self.at += 1;
            let right = self.term()?;
            if left.special != 0 || right.special != 0 {
                return None;
            }
            let sign = if op == b'+' { 1.0 } else { -1.0 };
            left = Val { pct: left.pct + sign * right.pct, px: left.px + sign * right.px, num: left.num && right.num, special: 0 };
        }
    }

    fn term(&mut self) -> Option<Val> {
        let mut left = self.factor()?;
        loop {
            self.skip();
            match self.text.get(self.at) {
                Some(b'*') => {
                    self.at += 1;
                    let right = self.factor()?;
                    left = match (left.num, right.num) {
                        (_, true) => Val { pct: left.pct * right.px, px: left.px * right.px, num: left.num, special: 0 },
                        (true, _) => Val { pct: right.pct * left.px, px: right.px * left.px, num: right.num, special: 0 },
                        _ => return None,
                    };
                }
                Some(b'/') => {
                    self.at += 1;
                    let right = self.factor()?;
                    if !right.num || right.px == 0.0 {
                        return None;
                    }
                    left = Val { pct: left.pct / right.px, px: left.px / right.px, num: left.num, special: 0 };
                }
                _ => return Some(left),
            }
        }
    }

    fn factor(&mut self) -> Option<Val> {
        self.skip();
        let rest = core::str::from_utf8(&self.text[self.at..]).ok()?;
        if rest.starts_with('(') {
            self.at += 1;
            let v = self.expr()?;
            self.skip();
            if self.text.get(self.at) != Some(&b')') {
                return None;
            }
            self.at += 1;
            return Some(v);
        }
        for name in ["calc", "min", "max", "clamp"] {
            if rest.len() > name.len() && rest[..name.len()].eq_ignore_ascii_case(name) && rest[name.len()..].starts_with('(') {
                return self.function(name);
            }
        }
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '+' | '*' | '/' | ')' | ',')).map_or(rest.len(), |e| e.max(1));
        // A '-' inside a token belongs to it (e.g. "1e-3"); a leading sign was handled by number_unit.
        let mut end = end;
        if let Some(minus) = rest[1.min(rest.len())..].find('-') {
            let at = minus + 1;
            if at < end && !rest[..at].ends_with(['e', 'E']) {
                end = at;
            }
        }
        let token = &rest[..end];
        self.at += end;
        if let Some(number) = token.strip_suffix('%').and_then(|n| n.parse::<f32>().ok()) {
            return Some(Val { pct: number, px: 0.0, num: false, special: 0 });
        }
        let (number, unit) = number_unit(token)?;
        if unit.is_empty() {
            return Some(Val { pct: 0.0, px: number, num: true, special: 0 });
        }
        Some(Val { pct: 0.0, px: unit_to_px(number, unit, self.env)?, num: false, special: 0 })
    }

    fn function(&mut self, name: &str) -> Option<Val> {
        if self.depth > 6 {
            return None;
        }
        self.at += name.len() + 1;
        let start = self.at;
        let mut depth = 1;
        while self.at < self.text.len() && depth > 0 {
            match self.text[self.at] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
        if depth != 0 {
            return None;
        }
        let inner = core::str::from_utf8(&self.text[start..self.at - 1]).ok()?;
        let args: Vec<Val> = split_commas(inner)
            .into_iter()
            .map(|arg| Calc { text: arg.trim().as_bytes(), at: 0, env: self.env, depth: self.depth + 1 }.expr())
            .collect::<Option<Vec<_>>>()?;
        match (name, args.as_slice()) {
            ("calc", [only]) => Some(*only),
            ("min", args) | ("max", args) if !args.is_empty() => {
                let is_min = name == "min";
                if args.iter().all(|a| a.pct == 0.0 && a.special == 0) {
                    let value = args.iter().map(|a| a.px).fold(if is_min { f32::MAX } else { f32::MIN }, |acc, v| if is_min { acc.min(v) } else { acc.max(v) });
                    return Some(Val { pct: 0.0, px: value, num: args.iter().all(|a| a.num), special: 0 });
                }
                let (a, b) = (args[0], *args.get(1)?);
                if args.len() == 2 && a.special == 0 && b.special == 0 {
                    let (percent, absolute) = if a.px == 0.0 && b.pct == 0.0 { (a, b) } else if b.px == 0.0 && a.pct == 0.0 { (b, a) } else { return Some(a) };
                    return Some(Val { pct: percent.pct, px: absolute.px, num: false, special: if is_min { 1 } else { 2 } });
                }
                Some(args[0])
            }
            ("clamp", [low, value, high]) => {
                if [low, value, high].iter().all(|a| a.pct == 0.0 && a.special == 0) {
                    Some(Val { pct: 0.0, px: value.px.max(low.px).min(high.px.max(low.px)), num: false, special: 0 })
                } else {
                    Some(*value)
                }
            }
            _ => None,
        }
    }
}

fn from_val(v: Val) -> Length {
    match (v.special, v.pct == 0.0) {
        (1, _) => Length::Min { pct: v.pct, px: v.px },
        (2, _) => Length::Max { pct: v.pct, px: v.px },
        (_, true) => Length::Px(v.px),
        (_, false) if v.px == 0.0 => Length::Percent(v.pct),
        _ => Length::Calc { pct: v.pct, px: v.px },
    }
}

/// Parses one length value: `auto`, `12px`, `50%`, `calc(100% - 2em)`, `min(100%, 600px)`...
pub fn parse_length(value: &str, env: &Env) -> Option<Length> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "auto" | "none" | "normal" => return Some(Length::Auto),
        "0" => return Some(Length::Px(0.0)),
        "min-content" | "-webkit-min-content" | "-moz-min-content" => return Some(Length::MinContent),
        "max-content" | "-webkit-max-content" | "-moz-max-content" => return Some(Length::MaxContent),
        "fit-content" | "-webkit-fit-content" | "-moz-fit-content" | "stretch" | "-webkit-fill-available" => return Some(Length::FitContent),
        _ => {}
    }
    if lower.starts_with("calc(") || lower.starts_with("min(") || lower.starts_with("max(") || lower.starts_with("clamp(") {
        let mut calc = Calc { text: value.as_bytes(), at: 0, env, depth: 0 };
        let v = calc.factor()?;
        calc.skip();
        return if calc.at == value.len() { Some(from_val(v)) } else { None };
    }
    if let Some(p) = lower.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(Length::Percent);
    }
    let (number, unit) = number_unit(&lower)?;
    unit_to_px(number, unit, env).map(Length::Px)
}

// ---- colours -----------------------------------------------------------------------------

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let channel = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (channel(h + 1.0 / 3.0), channel(h), channel(h - 1.0 / 3.0))
}

fn parse_angle(text: &str) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    let (n, unit) = number_unit(&text)?;
    Some(match unit {
        "" | "deg" => n,
        "turn" => n * 360.0,
        "rad" => n * 180.0 / core::f32::consts::PI,
        "grad" => n * 0.9,
        _ => return None,
    })
}

fn color_arguments(args: &str) -> Vec<&str> {
    args.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|part| !part.is_empty()).collect()
}

fn alpha_of(text: &str) -> f32 {
    match text.strip_suffix('%') {
        Some(p) => p.parse::<f32>().map_or(1.0, |p| p / 100.0),
        None => text.parse::<f32>().unwrap_or(1.0),
    }
    .clamp(0.0, 1.0)
}

fn pack(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 255.0) + 0.5) as u32;
    ((a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32) << 24 | c(r) << 16 | c(g) << 8 | c(b)
}

fn mix_srgb(a: u32, b: u32, weight_a: f32) -> u32 {
    let wb = 1.0 - weight_a;
    let alpha = (a >> 24) as f32 * weight_a + (b >> 24) as f32 * wb;
    let part = |shift: u32| ((a >> shift) & 0xff) as f32 * weight_a + ((b >> shift) & 0xff) as f32 * wb;
    ((alpha + 0.5) as u32) << 24 | ((part(16) + 0.5) as u32) << 16 | ((part(8) + 0.5) as u32) << 8 | (part(0) + 0.5) as u32
}

/// Parses a colour into `0xAARRGGBB`. `currentcolor` and unknown words give `None`.
pub fn parse_color(value: &str) -> Option<u32> {
    let value = value.trim().to_ascii_lowercase();
    if value == "transparent" {
        return Some(0);
    }
    if let Some(hex) = value.strip_prefix('#') {
        let digits: Vec<u32> = hex.chars().map(|c| c.to_digit(16)).collect::<Option<Vec<_>>>()?;
        return match digits.len() {
            3 => Some(0xff00_0000 | (digits[0] * 17) << 16 | (digits[1] * 17) << 8 | digits[2] * 17),
            4 => Some((digits[3] * 17) << 24 | (digits[0] * 17) << 16 | (digits[1] * 17) << 8 | digits[2] * 17),
            6 => Some(0xff00_0000 | digits.iter().fold(0, |acc, d| acc << 4 | d)),
            8 => {
                let rgb = digits[..6].iter().fold(0, |acc, d| acc << 4 | d);
                Some((digits[6] << 4 | digits[7]) << 24 | rgb)
            }
            _ => None,
        };
    }
    if let Some(open) = value.find('(') {
        let name = &value[..open];
        let args = value[open + 1..].strip_suffix(')')?;
        match name {
            "rgb" | "rgba" => {
                let parts = color_arguments(args);
                if parts.len() < 3 {
                    return None;
                }
                let channel = |part: &str| match part.strip_suffix('%') {
                    Some(p) => p.parse::<f32>().ok().map(|p| p * 2.55),
                    None => part.parse::<f32>().ok(),
                };
                return Some(pack(channel(parts[0])?, channel(parts[1])?, channel(parts[2])?, parts.get(3).map_or(1.0, |a| alpha_of(a))));
            }
            "hsl" | "hsla" => {
                let parts = color_arguments(args);
                if parts.len() < 3 {
                    return None;
                }
                let h = parse_angle(parts[0])?;
                let s = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let l = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let (r, g, b) = hsl_to_rgb(h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
                return Some(pack(r * 255.0, g * 255.0, b * 255.0, parts.get(3).map_or(1.0, |a| alpha_of(a))));
            }
            "hwb" => {
                let parts = color_arguments(args);
                if parts.len() < 3 {
                    return None;
                }
                let h = parse_angle(parts[0])?;
                let w = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let b = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let (r, g, bl) = hsl_to_rgb(h, 1.0, 0.5);
                let scale = |c: f32| (c * (1.0 - w - b) + w) * 255.0;
                return Some(pack(scale(r), scale(g), scale(bl), parts.get(3).map_or(1.0, |a| alpha_of(a))));
            }
            "light-dark" => return parse_color(split_commas(args).first()?),
            "color-mix" => {
                let parts = split_commas(args);
                if parts.len() < 3 {
                    return None;
                }
                let split = |part: &str| -> Option<(u32, Option<f32>)> {
                    let words = tokens(part.trim());
                    let pct = words.iter().find_map(|w| w.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()));
                    let color = words.iter().find_map(|w| if w.ends_with('%') { None } else { parse_color(w) })?;
                    Some((color, pct.map(|p| p / 100.0)))
                };
                let (a, pa) = split(parts[1])?;
                let (b, pb) = split(parts[2])?;
                let weight = match (pa, pb) {
                    (Some(p), _) => p,
                    (None, Some(p)) => 1.0 - p,
                    _ => 0.5,
                };
                return Some(mix_srgb(a, b, weight.clamp(0.0, 1.0)));
            }
            _ => return None,
        }
    }
    if let Ok(at) = colors::NAMED.binary_search_by(|(name, _)| (*name).cmp(value.as_str())) {
        return Some(0xff00_0000 | colors::NAMED[at].1);
    }
    Some(match value.as_str() {
        "canvas" | "field" | "window" | "buttonhighlight" => 0xffff_ffff,
        "canvastext" | "fieldtext" | "windowtext" | "buttontext" | "captiontext" => 0xff00_0000,
        "buttonface" | "threedface" => 0xffef_efef,
        "buttonborder" | "threedshadow" => 0xff76_7676,
        "linktext" => 0xff00_00ee,
        "visitedtext" => 0xff55_1a8b,
        "graytext" => 0xff6d_6d6d,
        "highlight" => 0xff35_84e4,
        "highlighttext" => 0xffff_ffff,
        _ => return None,
    })
}

/// The first colour found anywhere in a value such as `#fff url(x) no-repeat` or `linear-gradient(red, blue)`.
pub fn first_color(value: &str) -> Option<Color> {
    for token in tokens(value) {
        if let Some(color) = parse_color(token) {
            return Some(color);
        }
        if token.eq_ignore_ascii_case("currentcolor") {
            return Some(CURRENT);
        }
        if let Some(open) = token.find('(') {
            let lower = token.to_ascii_lowercase();
            if !lower.starts_with("rgb") && !lower.starts_with("hsl") && !lower.starts_with("url") && !lower.starts_with("hwb") && !lower.starts_with("color-mix") && !lower.starts_with("light-dark") {
                let inner = &token[open + 1..token.len().saturating_sub(1).max(open + 1)];
                for part in split_commas(inner) {
                    if let Some(color) = first_color(part) {
                        return Some(color);
                    }
                }
            }
        }
    }
    None
}

// ---- shadows and gradients ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

/// Parses `box-shadow`: a comma separated list of `[inset] x y [blur [spread]] [color]`.
pub fn parse_shadows(value: &str, env: &Env) -> Vec<Shadow> {
    if value.trim().eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for layer in split_commas(value) {
        let mut lengths: Vec<f32> = Vec::new();
        let (mut color, mut inset) = (CURRENT, false);
        for token in tokens(layer) {
            if token.eq_ignore_ascii_case("inset") {
                inset = true;
            } else if let Some(Length::Px(px)) = parse_length(token, env) {
                lengths.push(px);
            } else if let Some(c) = parse_color(token) {
                color = c;
            }
        }
        if lengths.len() >= 2 {
            out.push(Shadow { x: lengths[0], y: lengths[1], blur: lengths.get(2).copied().unwrap_or(0.0).max(0.0), spread: lengths.get(3).copied().unwrap_or(0.0), color, inset });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    /// Angle in degrees, 0 = towards the top, clockwise.
    Linear(f32),
    /// An ellipse centred in the box reaching the farthest corner.
    Radial,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    /// Colour and position (`Auto` when unspecified; `Percent` or `Px` along the gradient line).
    pub stops: Vec<(Color, Length)>,
}

fn side_angle(words: &[&str]) -> Option<f32> {
    let has = |w: &str| words.contains(&w);
    Some(match (has("top"), has("bottom"), has("left"), has("right")) {
        (true, _, false, false) => 0.0,
        (_, true, false, false) => 180.0,
        (false, false, true, _) => 270.0,
        (false, false, _, true) => 90.0,
        (true, _, _, true) => 45.0,
        (true, _, true, _) => 315.0,
        (_, true, _, true) => 135.0,
        (_, true, true, _) => 225.0,
        _ => return None,
    })
}

/// Parses `linear-gradient(...)`, `repeating-linear-gradient(...)`, `radial-gradient(...)`. Conic
/// gradients become a flat fill of their first stop.
pub fn parse_gradient(value: &str, env: &Env) -> Option<Gradient> {
    let value = value.trim();
    let open = value.find('(')?;
    let name = value[..open].to_ascii_lowercase();
    let inner = value[open + 1..].strip_suffix(')')?;
    let parts = split_commas(inner);
    let kind = match name.trim_start_matches("-webkit-").trim_start_matches("-moz-") {
        "linear-gradient" | "repeating-linear-gradient" => GradientKind::Linear(180.0),
        "radial-gradient" | "repeating-radial-gradient" => GradientKind::Radial,
        "conic-gradient" | "repeating-conic-gradient" => GradientKind::Linear(180.0),
        _ => return None,
    };
    let mut kind = kind;
    let mut start = 0;
    if let Some(first) = parts.first() {
        let first_lower = first.to_ascii_lowercase();
        let words: Vec<&str> = tokens(&first_lower).into_iter().collect();
        let is_color_first = first_color(first).is_some() && parse_color(first.trim()).is_some() || words.first().is_some_and(|w| parse_color(w).is_some());
        if !is_color_first {
            if let GradientKind::Linear(angle) = &mut kind {
                if let Some(a) = parse_angle(first) {
                    *angle = a;
                } else if words.first() == Some(&"to") {
                    *angle = side_angle(&words[1..])?;
                } else if !name.contains("conic") {
                    return None;
                }
                start = 1;
            } else {
                start = 1;
            }
        }
    }
    let mut stops: Vec<(Color, Length)> = Vec::new();
    for part in &parts[start..] {
        let words = tokens(part.trim());
        let color = words.iter().find_map(|w| parse_color(w).or_else(|| w.eq_ignore_ascii_case("currentcolor").then_some(CURRENT)));
        let Some(color) = color else { continue };
        let positions: Vec<Length> = words.iter().filter_map(|w| if parse_color(w).is_some() { None } else { parse_length(w, env) }).collect();
        if positions.is_empty() {
            stops.push((color, Length::Auto));
        } else {
            for position in positions {
                stops.push((color, position));
            }
        }
    }
    if stops.len() < 2 {
        let only = stops.first().copied()?;
        stops.push(only);
    }
    Some(Gradient { kind, stops })
}

// ---- var() ---------------------------------------------------------------------------------

pub type Vars = BTreeMap<String, String>;

/// Replaces every `var(--name, fallback)` in `value`. `None` if a variable is undefined and has no
/// fallback, or the references nest too deep (a cycle).
pub fn substitute_vars(value: &str, vars: &Vars) -> Option<String> {
    substitute(value, vars, 0)
}

fn substitute(value: &str, vars: &Vars, depth: u8) -> Option<String> {
    if !value.contains("var(") {
        return Some(value.to_string());
    }
    if depth > 8 {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("var(") {
        out.push_str(&rest[..at]);
        let body_start = at + 4;
        let mut level = 1;
        let mut end = body_start;
        for (i, c) in rest[body_start..].char_indices() {
            match c {
                '(' => level += 1,
                ')' => {
                    level -= 1;
                    if level == 0 {
                        end = body_start + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        if level != 0 {
            return None;
        }
        let body = &rest[body_start..end];
        let (name, fallback) = match body.find(',') {
            Some(comma) => (body[..comma].trim(), Some(body[comma + 1..].trim())),
            None => (body.trim(), None),
        };
        let resolved = match vars.get(name) {
            Some(found) => substitute(found, vars, depth + 1)?,
            None => substitute(fallback?, vars, depth + 1)?,
        };
        out.push_str(&resolved);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}
