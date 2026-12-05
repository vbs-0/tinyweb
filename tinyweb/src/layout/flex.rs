//! Flexbox: row and column containers with wrapping, grow/shrink/basis, `order`, gaps,
//! `justify-content`, `align-items`/`align-self`/`align-content` and auto margins.

use super::block::*;
use super::boxes::BoxId;
use super::*;
use crate::style::{FlexDir, FlexWrap, Place, Style};
use crate::values::Length;

struct It {
    id: BoxId,
    m: [i32; 4],
    auto: [bool; 4],
    ex: (i32, i32),
    base: i32,
    min: i32,
    max: i32,
    grow: f32,
    shrink: f32,
    main: i32,
    cross: i32,
}

fn place_of(item: &Style, container: &Style) -> Place {
    match item.align_self {
        Place::Auto => container.align_items,
        other => other,
    }
}

fn stretches(p: Place) -> bool {
    matches!(p, Place::Normal | Place::Stretch | Place::Auto)
}

impl<'a, 'b> Cx<'a, 'b> {
    fn spec(&self, s: &Style, l: Length, base: i32, ex: i32) -> Option<i32> {
        if l.is_auto() || l.is_content_keyword() || (l.has_percent() && base == 0) {
            return None;
        }
        let v = len(l, base);
        Some(if s.border_box { v } else { v + ex })
    }

    pub fn layout_flex(&mut self, id: BoxId, x: i32, y: i32, w: i32, forced_h: Option<i32>) -> i32 {
        let s = self.st(id);
        let tree = self.tree;
        let row = matches!(s.flex_direction, FlexDir::Row | FlexDir::RowReverse);
        let rev = matches!(s.flex_direction, FlexDir::RowReverse | FlexDir::ColumnReverse);
        let wrap = s.flex_wrap != FlexWrap::NoWrap;
        let (main_gap, cross_gap) = if row { (len(s.column_gap, w), len(s.row_gap, forced_h.unwrap_or(0))) } else { (len(s.row_gap, forced_h.unwrap_or(0)), len(s.column_gap, w)) };
        let main_avail: Option<i32> = if row { Some(w) } else { forced_h };
        let cross_avail: Option<i32> = if row { forced_h } else { Some(w) };
        let mut kids: Vec<BoxId> = Vec::new();
        for &k in &tree.boxes[id].children {
            if tree.is_out_of_flow(k) {
                self.queue_abs(k, x, y);
            } else {
                kids.push(k);
            }
        }
        kids.sort_by_key(|&k| self.st(k).order);
        if kids.is_empty() {
            return 0;
        }
        let mut items: Vec<It> = Vec::new();
        for &k in &kids {
            let sk = self.st(k);
            let (exh, exv) = self.extras(sk, w);
            let raw = self.margins(sk, w);
            let auto = [sk.margin[0].is_auto(), sk.margin[1].is_auto(), sk.margin[2].is_auto(), sk.margin[3].is_auto()];
            let m = [if auto[0] { 0 } else { raw[0] }, if auto[1] { 0 } else { raw[1] }, if auto[2] { 0 } else { raw[2] }, if auto[3] { 0 } else { raw[3] }];
            let (cmin, cmax) = self.intrinsic_content(k);
            let (base, min, max) = if row {
                let basis = if !sk.flex_basis.is_auto() { self.spec(sk, sk.flex_basis, w, exh) } else { None };
                let width = self.spec(sk, sk.width, w, exh);
                let base = basis.or(width).unwrap_or(cmax + exh);
                let min = self.spec(sk, sk.min_width, w, exh).unwrap_or(if sk.is_clipped() { 0 } else { (cmin + exh).min(width.unwrap_or(i32::MAX)) });
                (base, min, self.spec(sk, sk.max_width, w, exh).unwrap_or(i32::MAX))
            } else {
                let cw = self.flex_item_cross(sk, k, w, &m, exh, s);
                let ch = self.measure(k, (cw - exh).max(0)).0;
                let content_based = self.used_height(sk, ch, w, forced_h, exv) + exv;
                let basis = if !sk.flex_basis.is_auto() { self.spec(sk, sk.flex_basis, forced_h.unwrap_or(0), exv) } else { None };
                let height = self.spec(sk, sk.height, forced_h.unwrap_or(0), exv);
                let base = basis.or(height).unwrap_or(content_based);
                // CSS Flexbox 4.5: a non-clipped item's automatic minimum main size is its
                // content-based minimum size, capped only by a definite preferred main size
                // (flex-basis does not cap it, so `flex: 1` sticky-footer content overflows the
                // container instead of collapsing onto whatever follows it).
                let auto_min = if sk.is_clipped() { 0 } else { (ch + exv).min(height.unwrap_or(i32::MAX)) };
                (base, self.spec(sk, sk.min_height, forced_h.unwrap_or(0), exv).unwrap_or(auto_min), self.spec(sk, sk.max_height, forced_h.unwrap_or(0), exv).unwrap_or(i32::MAX))
            };
            items.push(It { id: k, m, auto, ex: (exh, exv), base, min, max: max.max(min), grow: sk.flex_grow, shrink: sk.flex_shrink, main: 0, cross: 0 });
        }
        let mmain = |it: &It| if row { it.m[1] + it.m[3] } else { it.m[0] + it.m[2] };
        let mcross = |it: &It| if row { it.m[0] + it.m[2] } else { it.m[1] + it.m[3] };
        // Break into lines.
        let limit = main_avail.unwrap_or(i32::MAX);
        let mut lines: Vec<Vec<usize>> = alloc::vec![Vec::new()];
        let mut sum = 0;
        for (i, it) in items.iter().enumerate() {
            let outer = it.base.clamp(it.min, it.max) + mmain(it);
            let cur = lines.last_mut().unwrap();
            if wrap && !cur.is_empty() && sum + main_gap + outer > limit {
                lines.push(Vec::new());
                sum = 0;
            }
            let cur = lines.last_mut().unwrap();
            sum += if cur.is_empty() { 0 } else { main_gap };
            sum += outer;
            cur.push(i);
        }
        // Resolve flexible lengths line by line.
        for line in &lines {
            let n = line.len() as i32;
            let gaps = main_gap * (n - 1);
            let mut frozen = alloc::vec![false; line.len()];
            for (j, &i) in line.iter().enumerate() {
                items[i].main = items[i].base.clamp(items[i].min, items[i].max);
                let _ = j;
            }
            let Some(avail) = main_avail else { continue };
            for _ in 0..4 {
                let used: i32 = line.iter().enumerate().map(|(j, &i)| (if frozen[j] { items[i].main } else { items[i].base }) + mmain(&items[i])).sum::<i32>() + gaps;
                let free = avail - used;
                let factor = |it: &It| if free >= 0 { it.grow } else { it.shrink * it.base as f32 };
                let total: f32 = line.iter().enumerate().filter(|(j, _)| !frozen[*j]).map(|(_, &i)| factor(&items[i])).sum();
                if total <= 0.0 || free == 0 {
                    for (j, &i) in line.iter().enumerate() {
                        if !frozen[j] {
                            items[i].main = items[i].base.clamp(items[i].min, items[i].max);
                        }
                    }
                    break;
                }
                let mut violated = false;
                for (j, &i) in line.iter().enumerate() {
                    if frozen[j] {
                        continue;
                    }
                    let target = items[i].base as f32 + free as f32 * factor(&items[i]) / total;
                    let clamped = (target.round() as i32).clamp(items[i].min, items[i].max);
                    items[i].main = clamped;
                    if clamped != target.round() as i32 {
                        violated = true;
                        frozen[j] = true;
                    }
                }
                if !violated {
                    break;
                }
            }
        }
        // Cross sizes.
        let mut line_cross: Vec<i32> = Vec::new();
        for line in &lines {
            let mut lc = 0;
            for &i in line {
                let sk = self.st(items[i].id);
                let (exh, exv) = items[i].ex;
                let cross = if row {
                    let ch = self.measure(items[i].id, (items[i].main - exh).max(0)).0;
                    match self.spec(sk, sk.height, forced_h.unwrap_or(0), exv) {
                        Some(h) => h,
                        None => self.used_height(sk, ch, w, forced_h, exv) + exv,
                    }
                } else {
                    let m = items[i].m;
                    self.flex_item_cross(sk, items[i].id, w, &m, exh, s)
                };
                items[i].cross = cross;
                lc = lc.max(cross + mcross(&items[i]));
            }
            line_cross.push(lc);
        }
        if !wrap {
            if let Some(c) = cross_avail {
                line_cross[0] = c;
            }
        }
        let total_cross: i32 = line_cross.iter().sum::<i32>() + cross_gap * (lines.len() as i32 - 1);
        let (mut cross_start, mut cross_between) = (0, 0);
        if let (true, Some(c)) = (wrap && lines.len() > 1 || (wrap && cross_avail.is_some()), cross_avail) {
            let free = c - total_cross;
            let n = lines.len() as i32;
            match s.align_content {
                Place::Start => {}
                Place::End => cross_start = free.max(0),
                Place::Center => cross_start = (free / 2).max(0),
                Place::SpaceBetween if n > 1 => cross_between = (free / (n - 1)).max(0),
                Place::SpaceAround => {
                    cross_between = (free / n).max(0);
                    cross_start = cross_between / 2;
                }
                Place::SpaceEvenly => {
                    cross_between = (free / (n + 1)).max(0);
                    cross_start = cross_between;
                }
                _ => {
                    if free > 0 {
                        for lc in line_cross.iter_mut() {
                            *lc += free / n;
                        }
                    }
                }
            }
        }
        let order: Vec<usize> = if s.flex_wrap == FlexWrap::WrapReverse { (0..lines.len()).rev().collect() } else { (0..lines.len()).collect() };
        let mut cross_at = cross_start;
        let mut main_extent = 0;
        for &li in &order {
            let line = &lines[li];
            let mut idx: Vec<usize> = line.clone();
            if rev {
                idx.reverse();
            }
            let n = idx.len() as i32;
            let used: i32 = idx.iter().map(|&i| items[i].main + mmain(&items[i])).sum::<i32>() + main_gap * (n - 1);
            let mut free = main_avail.map_or(0, |a| a - used);
            let autos: i32 = idx.iter().map(|&i| if row { items[i].auto[1] as i32 + items[i].auto[3] as i32 } else { items[i].auto[0] as i32 + items[i].auto[2] as i32 }).sum();
            let mut auto_share = 0;
            if autos > 0 && free > 0 {
                auto_share = free / autos;
                free = 0;
            }
            let (mut offset, mut between) = (0, main_gap);
            let flip = |p: Place| if rev { match p { Place::Start => Place::End, Place::End => Place::Start, o => o } } else { p };
            match flip(s.justify_content) {
                Place::End => offset = free.max(0),
                Place::Center => offset = (free / 2).max(0),
                Place::SpaceBetween if n > 1 && free > 0 => between = main_gap + free / (n - 1),
                Place::SpaceAround if free > 0 => {
                    let share = free / n;
                    offset = share / 2;
                    between = main_gap + share;
                }
                Place::SpaceEvenly if free > 0 => {
                    let share = free / (n + 1);
                    offset = share;
                    between = main_gap + share;
                }
                _ => {}
            }
            let lc = line_cross[li];
            let mut pos = offset;
            for &i in &idx {
                let sk = self.st(items[i].id);
                let it = &items[i];
                let (ms, me) = if row { (it.m[3] + if it.auto[3] { auto_share } else { 0 }, it.m[1] + if it.auto[1] { auto_share } else { 0 }) } else { (it.m[0] + if it.auto[0] { auto_share } else { 0 }, it.m[2] + if it.auto[2] { auto_share } else { 0 }) };
                let (cs_m, ce_m) = if row { (it.m[0], it.m[2]) } else { (it.m[3], it.m[1]) };
                let (auto_cs, auto_ce) = if row { (it.auto[0], it.auto[2]) } else { (it.auto[3], it.auto[1]) };
                let align = place_of(sk, s);
                let cross_auto = if row { sk.height.is_auto() } else { sk.width.is_auto() };
                let mut cross = it.cross;
                let free_cross = lc - cross - cs_m - ce_m;
                let mut cross_off = cs_m;
                if auto_cs || auto_ce {
                    if auto_cs && auto_ce {
                        cross_off += (free_cross / 2).max(0);
                    } else if auto_cs {
                        cross_off += free_cross.max(0);
                    }
                } else if stretches(align) && cross_auto {
                    cross = (lc - cs_m - ce_m).max(0);
                } else {
                    let end = matches!(align, Place::End) != (s.flex_wrap == FlexWrap::WrapReverse && false);
                    match align {
                        Place::End if end => cross_off += free_cross,
                        Place::Center => cross_off += free_cross / 2,
                        _ => {}
                    }
                }
                let main_pos = pos + ms;
                let (bx, by, bw, bh) = if row { (x + main_pos, y + cross_at + cross_off, it.main, cross) } else { (x + cross_off + cross_at, y + main_pos, cross, it.main) };
                let id = it.id;
                self.layout_box_at(id, bx, by, bw, Some(bh), Some(bh));
                pos += ms + it.main + me + between;
            }
            main_extent = main_extent.max(used + if autos > 0 { 0 } else { 0 });
            cross_at += lc + cross_gap + cross_between;
        }
        if row { cross_at - cross_gap - cross_between.min(0) } else { main_extent.max(forced_h.unwrap_or(0).min(main_extent)) }
    }

    /// The border-box cross size (width) of a column item.
    fn flex_item_cross(&mut self, sk: &Style, k: BoxId, w: i32, m: &[i32; 4], exh: i32, container: &Style) -> i32 {
        if let Some(spec) = self.spec(sk, sk.width, w, exh) {
            return spec;
        }
        if stretches(place_of(sk, container)) {
            return (w - m[1] - m[3]).max(0);
        }
        let (cmin, cmax) = self.intrinsic_content(k);
        super::block::fits((w - m[1] - m[3] - exh).max(0), cmin, cmax) + exh
    }

    pub fn flex_intrinsic(&mut self, id: BoxId) -> (i32, i32) {
        let s = self.st(id);
        let tree = self.tree;
        let row = matches!(s.flex_direction, FlexDir::Row | FlexDir::RowReverse);
        let gap = if row { len(s.column_gap, 0) } else { len(s.row_gap, 0) };
        let (mut min, mut max, mut count) = (0, 0, 0);
        let (mut sum_min, mut sum_max) = (0, 0);
        for &k in &tree.boxes[id].children {
            if tree.is_out_of_flow(k) {
                continue;
            }
            let (kmin, kmax) = self.outer_intrinsic(k);
            min = min.max(kmin);
            max = max.max(kmax);
            sum_min += kmin;
            sum_max += kmax;
            count += 1;
        }
        let gaps = gap * (count - 1).max(0);
        if row {
            (if s.flex_wrap == FlexWrap::NoWrap { sum_min + gaps } else { min }, sum_max + gaps)
        } else {
            (min, max)
        }
    }
}
