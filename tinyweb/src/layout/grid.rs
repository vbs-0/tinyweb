//! CSS grid: explicit tracks (lengths, `fr`, `auto`, `minmax`, `repeat`, auto-fill/fit), named
//! areas, line and span placement, row-major auto-placement, gaps and item alignment.

use super::block::*;
use super::boxes::BoxId;
use super::*;
use crate::style::{GridLine, GridStyle, Place, Track, TrackSize};

#[derive(Clone, Copy)]
enum Kind {
    Fixed(i32),
    /// Flexible: a minimum size and the fraction.
    Fr(i32, f32),
    Content { min: bool },
}

struct G {
    id: BoxId,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
}

fn line_index(line: &GridLine, count: usize) -> Option<usize> {
    match line {
        GridLine::Line(n) if *n > 0 => Some(*n as usize - 1),
        GridLine::Line(n) if *n < 0 => (count as i32 + 1 + *n).try_into().ok(),
        _ => None,
    }
}

impl<'a, 'b> Cx<'a, 'b> {
    fn classify(&self, t: &Track, base: i32) -> Kind {
        let fixed = |l: &crate::values::Length| len(*l, base);
        match (t.min, t.max) {
            (_, TrackSize::Fr(f)) => Kind::Fr(if let TrackSize::Length(l) = t.min { fixed(&l) } else { 0 }, f),
            (TrackSize::Length(_), TrackSize::Length(l)) => Kind::Fixed(fixed(&l)),
            (TrackSize::Length(l), _) => Kind::Fixed(fixed(&l)),
            (_, TrackSize::Length(l)) => Kind::Fixed(fixed(&l)),
            (TrackSize::MinContent, TrackSize::MinContent) => Kind::Content { min: true },
            _ => Kind::Content { min: false },
        }
    }

    fn expand(&self, list: &crate::style::TrackList, avail: i32, gap: i32) -> Vec<Track> {
        let mut out = list.before.clone();
        if let Some((fit, pattern)) = &list.repeat {
            let fixed: i32 = list.before.iter().chain(list.after.iter()).map(|t| match self.classify(t, avail) { Kind::Fixed(v) => v, Kind::Fr(m, _) => m, _ => 0 }).sum();
            let each: i32 = pattern.iter().map(|t| match self.classify(t, avail) { Kind::Fixed(v) => v, Kind::Fr(m, _) => m.max(1), _ => 1 }).sum::<i32>().max(1);
            let used_gaps = gap * (list.before.len() + list.after.len()) as i32;
            let room = (avail - fixed - used_gaps).max(0);
            let count = ((room + gap) / (each + gap * pattern.len() as i32).max(1)).max(1) as usize;
            let _ = fit;
            for _ in 0..count.min(200) {
                out.extend(pattern.iter().copied());
            }
        }
        out.extend(list.after.iter().copied());
        out
    }

    pub fn layout_grid(&mut self, id: BoxId, x: i32, y: i32, w: i32, forced_h: Option<i32>) -> i32 {
        let s = self.st(id);
        let tree = self.tree;
        let gs: GridStyle = s.grid.as_deref().cloned().unwrap_or_default();
        let (cgap, rgap) = (len(s.column_gap, w), len(s.row_gap, forced_h.unwrap_or(0)));
        let mut cols = self.expand(&gs.columns, w, cgap);
        let mut rows = self.expand(&gs.rows, forced_h.unwrap_or(0), rgap);
        let mut areas: Map<&str, (usize, usize, usize, usize)> = Map::new();
        for (r, row) in gs.areas.iter().enumerate() {
            for (c, name) in row.iter().enumerate() {
                if name == "." {
                    continue;
                }
                let e = areas.entry(name.as_str()).or_insert((r, c, r + 1, c + 1));
                e.2 = e.2.max(r + 1);
                e.3 = e.3.max(c + 1);
            }
        }
        if cols.is_empty() && !gs.areas.is_empty() {
            let n = gs.areas.iter().map(|r| r.len()).max().unwrap_or(0);
            cols = alloc::vec![Track { min: TrackSize::Auto, max: TrackSize::Fr(1.0) }; n];
        }
        if rows.is_empty() && !gs.areas.is_empty() {
            rows = alloc::vec![gs.auto_rows; gs.areas.len()];
        }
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
        // Placement.
        let mut occupied: Vec<Vec<bool>> = Vec::new();
        let mut placed: Vec<G> = Vec::new();
        let ncols_explicit = cols.len().max(1);
        let mut cursor = (0usize, 0usize);
        let mut pending: Vec<(BoxId, Option<usize>, usize, Option<usize>, usize)> = Vec::new();
        for &k in &kids {
            let sk = self.st(k);
            if let Some(name) = &sk.grid_area {
                if let Some(&(r0, c0, r1, c1)) = areas.get(&**name) {
                    placed.push(G { id: k, r0, r1, c0, c1 });
                    continue;
                }
            }
            let named = |l: &GridLine, col: bool, end: bool| -> Option<usize> {
                if let GridLine::Name(n) = l {
                    let a = areas.get(n.as_str())?;
                    return Some(match (col, end) { (true, false) => a.1, (true, true) => a.3, (false, false) => a.0, (false, true) => a.2 });
                }
                None
            };
            let axis = |(a, b): &(GridLine, GridLine), count: usize, col: bool| -> (Option<usize>, usize) {
                let start = line_index(a, count).or_else(|| named(a, col, false));
                let end = line_index(b, count).or_else(|| named(b, col, true));
                let span = match (a, b) {
                    (_, GridLine::Span(n)) | (GridLine::Span(n), _) => *n as usize,
                    _ => match (start, end) {
                        (Some(s0), Some(e0)) => e0.saturating_sub(s0).max(1),
                        _ => 1,
                    },
                };
                match (start, end) {
                    (Some(s0), _) => (Some(s0), span.max(1)),
                    (None, Some(e0)) if !matches!(b, GridLine::Span(_)) => (Some(e0.saturating_sub(span)), span.max(1)),
                    _ => (None, span.max(1)),
                }
            };
            let (c0, cs) = axis(&sk.grid_column, cols.len(), true);
            let (r0, rs) = axis(&sk.grid_row, rows.len(), false);
            pending.push((k, r0, rs, c0, cs));
        }
        let mark = |occupied: &mut Vec<Vec<bool>>, r0: usize, r1: usize, c0: usize, c1: usize| {
            while occupied.len() < r1 {
                occupied.push(Vec::new());
            }
            for row in occupied.iter_mut().take(r1).skip(r0) {
                if row.len() < c1 {
                    row.resize(c1, false);
                }
                for cell in row.iter_mut().take(c1).skip(c0) {
                    *cell = true;
                }
            }
        };
        for g in &placed {
            mark(&mut occupied, g.r0, g.r1, g.c0, g.c1);
        }
        let free = |occupied: &Vec<Vec<bool>>, r: usize, c: usize, rs: usize, cs: usize| -> bool {
            (r..r + rs).all(|rr| (c..c + cs).all(|cc| !occupied.get(rr).and_then(|row| row.get(cc)).copied().unwrap_or(false)))
        };
        for (k, r0, rs, c0, cs) in pending {
            let ncols = ncols_explicit.max(c0.map_or(0, |c| c + cs)).max(cs);
            let (r, c) = match (r0, c0) {
                (Some(r), Some(c)) => (r, c),
                (Some(r), None) => (r, (0..=ncols.saturating_sub(cs)).find(|&c| free(&occupied, r, c, rs, cs)).unwrap_or(0)),
                (None, Some(c)) => ((cursor.0..cursor.0 + 1000).find(|&r| free(&occupied, r, c, rs, cs)).unwrap_or(cursor.0), c),
                (None, None) => {
                    let mut found = None;
                    'scan: for r in cursor.0.. {
                        let start = if r == cursor.0 { cursor.1 } else { 0 };
                        for c in start..=ncols.saturating_sub(cs) {
                            if free(&occupied, r, c, rs, cs) {
                                found = Some((r, c));
                                break 'scan;
                            }
                        }
                        if r > cursor.0 + 2000 {
                            break;
                        }
                    }
                    let (r, c) = found.unwrap_or((cursor.0, 0));
                    cursor = (r, c + cs);
                    (r, c)
                }
            };
            mark(&mut occupied, r, r + rs, c, c + cs);
            placed.push(G { id: k, r0: r, r1: r + rs, c0: c, c1: c + cs });
        }
        let ncols = placed.iter().map(|g| g.c1).max().unwrap_or(0).max(cols.len());
        let nrows = placed.iter().map(|g| g.r1).max().unwrap_or(0).max(rows.len());
        while cols.len() < ncols {
            cols.push(gs.auto_columns);
        }
        while rows.len() < nrows {
            rows.push(gs.auto_rows);
        }
        // Column sizes.
        let kinds_c: Vec<Kind> = cols.iter().map(|t| self.classify(t, w)).collect();
        let mut csz: Vec<i32> = kinds_c.iter().map(|k| match k { Kind::Fixed(v) => *v, Kind::Fr(m, _) => *m, Kind::Content { .. } => 0 }).collect();
        for g in &placed {
            if g.c1 - g.c0 == 1 {
                if let Kind::Content { min } = kinds_c[g.c0] {
                    let (imin, imax) = self.outer_intrinsic(g.id);
                    csz[g.c0] = csz[g.c0].max(if min { imin } else { imax });
                }
            }
        }
        for g in &placed {
            let span = g.c1 - g.c0;
            if span > 1 {
                let (_, imax) = self.outer_intrinsic(g.id);
                let have: i32 = csz[g.c0..g.c1].iter().sum::<i32>() + cgap * (span as i32 - 1);
                if imax > have {
                    let flexible: Vec<usize> = (g.c0..g.c1).filter(|&c| matches!(kinds_c[c], Kind::Content { .. })).collect();
                    if !flexible.is_empty() {
                        let add = (imax - have) / flexible.len() as i32;
                        for c in flexible {
                            csz[c] += add;
                        }
                    }
                }
            }
        }
        let total_gaps = cgap * (ncols as i32 - 1).max(0);
        let used: i32 = csz.iter().sum::<i32>() + total_gaps;
        let free_w = w - used;
        let fr_total: f32 = kinds_c.iter().map(|k| if let Kind::Fr(_, f) = k { *f } else { 0.0 }).sum();
        if fr_total > 0.0 {
            let fr_base: i32 = kinds_c.iter().zip(&csz).map(|(k, s)| if matches!(k, Kind::Fr(..)) { *s } else { 0 }).sum();
            let room = (free_w + fr_base).max(0);
            for (c, k) in kinds_c.iter().enumerate() {
                if let Kind::Fr(min, f) = k {
                    csz[c] = ((room as f32 * f / fr_total) as i32).max(*min);
                }
            }
        } else if free_w > 0 && s.justify_content != Place::Start && !matches!(s.justify_content, Place::End | Place::Center | Place::SpaceBetween | Place::SpaceAround | Place::SpaceEvenly) {
            let autos: Vec<usize> = (0..ncols).filter(|&c| matches!(kinds_c[c], Kind::Content { min: false })).collect();
            if !autos.is_empty() {
                let add = free_w / autos.len() as i32;
                for c in autos {
                    csz[c] += add;
                }
            }
        }
        let col_pos: Vec<i32> = {
            let mut p = Vec::new();
            let mut at = 0;
            for c in 0..ncols {
                p.push(at);
                at += csz[c] + cgap;
            }
            p
        };
        // Row sizes: content first.
        let kinds_r: Vec<Kind> = rows.iter().map(|t| self.classify(t, forced_h.unwrap_or(0))).collect();
        let mut rsz: Vec<i32> = kinds_r.iter().map(|k| match k { Kind::Fixed(v) => *v, Kind::Fr(m, _) => *m, Kind::Content { .. } => 0 }).collect();
        let item_w = |g: &G, csz: &Vec<i32>| -> i32 { csz[g.c0..g.c1].iter().sum::<i32>() + cgap * (g.c1 - g.c0 - 1) as i32 };
        let mut heights: Vec<i32> = Vec::new();
        for g in &placed {
            let sk = self.st(g.id);
            let (exh, exv) = self.extras(sk, w);
            let m = self.margins(sk, w);
            let aw = item_w(g, &csz);
            let bw = self.grid_item_width(sk, g.id, aw, &m, exh, s);
            let ch = self.measure(g.id, (bw - exh).max(0)).0;
            let bh = if sk.height.is_auto() { self.used_height(sk, ch, w, None, exv) + exv } else { self.used_height(sk, ch, w, None, exv) + if sk.border_box { 0 } else { 0 } + exv * 0 };
            let outer = bh + m[0] + m[2];
            heights.push(outer);
            if g.r1 - g.r0 == 1 && matches!(kinds_r[g.r0], Kind::Content { .. } | Kind::Fr(..)) {
                rsz[g.r0] = rsz[g.r0].max(outer);
            }
        }
        for (g, &outer) in placed.iter().zip(&heights) {
            let span = g.r1 - g.r0;
            if span > 1 {
                let have: i32 = rsz[g.r0..g.r1].iter().sum::<i32>() + rgap * (span as i32 - 1);
                if outer > have {
                    rsz[g.r1 - 1] += outer - have;
                }
            }
        }
        if let Some(fh) = forced_h {
            let used: i32 = rsz.iter().sum::<i32>() + rgap * (nrows as i32 - 1).max(0);
            let fr: f32 = kinds_r.iter().map(|k| if let Kind::Fr(_, f) = k { *f } else { 0.0 }).sum();
            if fr > 0.0 && fh > used {
                let extra = fh - used;
                for (r, k) in kinds_r.iter().enumerate() {
                    if let Kind::Fr(_, f) = k {
                        rsz[r] += (extra as f32 * f / fr) as i32;
                    }
                }
            } else if fh > used && matches!(s.align_content, Place::Normal | Place::Stretch) {
                let autos: Vec<usize> = (0..nrows).filter(|&r| matches!(kinds_r[r], Kind::Content { .. })).collect();
                if !autos.is_empty() {
                    let add = (fh - used) / autos.len() as i32;
                    for r in autos {
                        rsz[r] += add;
                    }
                }
            }
        }
        let row_pos: Vec<i32> = {
            let mut p = Vec::new();
            let mut at = 0;
            for r in 0..nrows {
                p.push(at);
                at += rsz[r] + rgap;
            }
            p
        };
        for g in &placed {
            let sk = self.st(g.id);
            let (exh, exv) = self.extras(sk, w);
            let m = self.margins(sk, w);
            let aw = item_w(g, &csz);
            let ah: i32 = rsz[g.r0..g.r1].iter().sum::<i32>() + rgap * (g.r1 - g.r0 - 1) as i32;
            let bw = self.grid_item_width(sk, g.id, aw, &m, exh, s);
            let ch = self.measure(g.id, (bw - exh).max(0)).0;
            let natural_h = self.used_height(sk, ch, w, None, exv) + exv;
            let align = match sk.align_self { Place::Auto => s.align_items, o => o };
            let bh = if sk.height.is_auto() && matches!(align, Place::Normal | Place::Stretch) { (ah - m[0] - m[2]).max(natural_h) } else { natural_h };
            let justify = match sk.justify_self { Place::Auto => s.justify_items, o => o };
            let free_x = aw - bw - m[1] - m[3];
            let free_y = ah - bh - m[0] - m[2];
            let dx = match justify { Place::End => free_x, Place::Center => free_x / 2, _ => 0 };
            let dy = match align { Place::End => free_y, Place::Center => free_y / 2, _ => 0 };
            self.layout_box_at(g.id, x + col_pos[g.c0] + m[3] + dx.max(0), y + row_pos[g.r0] + m[0] + dy.max(0), bw, Some(bh), Some(bh));
        }
        rsz.iter().sum::<i32>() + rgap * (nrows as i32 - 1).max(0)
    }

    fn grid_item_width(&mut self, sk: &crate::style::Style, id: BoxId, area_w: i32, m: &[i32; 4], exh: i32, container: &crate::style::Style) -> i32 {
        if !sk.width.is_auto() && !sk.width.is_content_keyword() {
            let v = len(sk.width, area_w);
            return if sk.border_box { v } else { v + exh };
        }
        let justify = match sk.justify_self { Place::Auto => container.justify_items, o => o };
        if matches!(justify, Place::Normal | Place::Stretch) {
            return (area_w - m[1] - m[3]).max(0);
        }
        let (min, max) = self.intrinsic_content(id);
        fits((area_w - m[1] - m[3] - exh).max(0), min, max) + exh
    }

    pub fn grid_intrinsic(&mut self, id: BoxId) -> (i32, i32) {
        let s = self.st(id);
        let tree = self.tree;
        let ncols = s.grid.as_ref().map_or(1, |g| (g.columns.before.len() + g.columns.after.len() + g.columns.repeat.as_ref().map_or(0, |(_, p)| p.len())).max(1));
        let gap = len(s.column_gap, 0);
        let (mut min, mut sum_max, mut n) = (0, 0, 0);
        for &k in &tree.boxes[id].children {
            if tree.is_out_of_flow(k) {
                continue;
            }
            let (kmin, kmax) = self.outer_intrinsic(k);
            min = min.max(kmin);
            if n < ncols {
                sum_max += kmax;
            }
            n += 1;
        }
        (min, sum_max + gap * (n.min(ncols) as i32 - 1).max(0))
    }
}
