//! Table layout: automatic column widths from cell content, `colspan` and `rowspan`, fixed layout,
//! cell vertical alignment, captions and a simple collapsed-border model.

use super::block::*;
use super::boxes::{BoxId, BoxKind};
use super::*;
use crate::style::VAlign;
use crate::values::Length;

struct Cell {
    id: BoxId,
    row: usize,
    col: usize,
    rs: usize,
    cs: usize,
}

struct Tbl {
    cells: Vec<Cell>,
    rows: Vec<BoxId>,
    captions: Vec<BoxId>,
    ncols: usize,
}

impl<'a, 'b> Cx<'a, 'b> {
    fn span_attr(&self, id: BoxId, name: &str, max: usize) -> usize {
        self.tree.boxes[id].node.and_then(|n| self.dom.attr(n, name)).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).clamp(0, max)
    }

    fn collect_table(&self, id: BoxId) -> Tbl {
        let tree = self.tree;
        let mut head: Vec<BoxId> = Vec::new();
        let mut body: Vec<BoxId> = Vec::new();
        let mut foot: Vec<BoxId> = Vec::new();
        let mut captions = Vec::new();
        for &k in &tree.boxes[id].children {
            match tree.boxes[k].kind {
                BoxKind::Caption => captions.push(k),
                BoxKind::Row => body.push(k),
                BoxKind::RowGroup => {
                    let tag = tree.boxes[k].node.and_then(|n| self.dom.tag(n)).unwrap_or("");
                    let target = match tag {
                        "thead" => &mut head,
                        "tfoot" => &mut foot,
                        _ => &mut body,
                    };
                    for &r in &tree.boxes[k].children {
                        if tree.boxes[r].kind == BoxKind::Row {
                            target.push(r);
                        }
                    }
                }
                _ => {}
            }
        }
        let rows: Vec<BoxId> = head.into_iter().chain(body).chain(foot).collect();
        let mut cells = Vec::new();
        let mut occupied: Vec<Vec<bool>> = alloc::vec![Vec::new(); rows.len()];
        let mut ncols = 0;
        for (r, &row) in rows.iter().enumerate() {
            let mut col = 0;
            for &c in &tree.boxes[row].children {
                if tree.boxes[c].kind != BoxKind::Cell {
                    continue;
                }
                while occupied[r].get(col).copied().unwrap_or(false) {
                    col += 1;
                }
                let cs = self.span_attr(c, "colspan", 64).max(1);
                let rs = match self.span_attr(c, "rowspan", 200) {
                    0 => rows.len() - r,
                    n => n.min(rows.len() - r),
                };
                for rr in r..r + rs {
                    if occupied[rr].len() < col + cs {
                        occupied[rr].resize(col + cs, false);
                    }
                    for cc in col..col + cs {
                        occupied[rr][cc] = true;
                    }
                }
                cells.push(Cell { id: c, row: r, col, rs, cs });
                col += cs;
                ncols = ncols.max(col);
            }
        }
        Tbl { cells, rows, captions, ncols }
    }

    fn spacing(&self, id: BoxId) -> (i32, i32) {
        let s = self.st(id);
        if s.border_collapse { (0, 0) } else { (px(s.border_spacing.0), px(s.border_spacing.1)) }
    }

    /// Min and max content widths per column (cell padding and border included).
    fn column_sizes(&mut self, t: &Tbl, id: BoxId, table_w: i32) -> (Vec<i32>, Vec<i32>) {
        let (sp, _) = self.spacing(id);
        let mut min = alloc::vec![0; t.ncols];
        let mut max = alloc::vec![0; t.ncols];
        let mut spanning: Vec<(usize, usize, i32, i32)> = Vec::new();
        for c in &t.cells {
            let s = self.st(c.id);
            let (ex, _) = self.extras(s, table_w);
            let (cmin, cmax) = self.intrinsic_content(c.id);
            let fixed = match s.width {
                Length::Px(_) => Some(len(s.width, table_w) + if s.border_box { 0 } else { ex }),
                Length::Percent(p) => Some(px(table_w as f32 * p / 100.0)),
                _ => None,
            };
            let (cmin, mut cmax) = (cmin + ex, cmax + ex);
            if let Some(f) = fixed {
                cmax = f.max(cmin);
            }
            if c.cs == 1 {
                min[c.col] = min[c.col].max(cmin);
                max[c.col] = max[c.col].max(cmax);
            } else {
                spanning.push((c.col, c.cs, cmin, cmax));
            }
        }
        for (col, cs, cmin, cmax) in spanning {
            let gaps = sp * (cs as i32 - 1);
            let have_min: i32 = min[col..col + cs].iter().sum::<i32>() + gaps;
            let have_max: i32 = max[col..col + cs].iter().sum::<i32>() + gaps;
            for c in col..col + cs {
                if cmin > have_min {
                    min[c] += (cmin - have_min) / cs as i32;
                }
                if cmax > have_max {
                    max[c] += (cmax - have_max) / cs as i32;
                }
                max[c] = max[c].max(min[c]);
            }
        }
        (min, max)
    }

    pub fn table_intrinsic(&mut self, id: BoxId) -> (i32, i32) {
        let t = self.collect_table(id);
        if t.ncols == 0 {
            return (0, 0);
        }
        let (sp, _) = self.spacing(id);
        let (min, max) = self.column_sizes(&t, id, 0);
        let overhead = sp * (t.ncols as i32 + 1);
        (min.iter().sum::<i32>() + overhead, max.iter().sum::<i32>() + overhead)
    }

    /// The border-box width a table takes in a container `avail` wide.
    pub fn table_width(&mut self, id: BoxId, avail: i32) -> i32 {
        let s = self.st(id);
        let (ex, _) = self.extras(s, avail);
        let m = self.margins(s, avail);
        let (cmin, cmax) = self.intrinsic_content(id);
        let room = (avail - m[1].max(0) - m[3].max(0)).max(0);
        match s.width {
            Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent => fits((room - ex).max(0), cmin, cmax) + ex,
            other => len(other, avail).max(cmin + ex),
        }
    }

    pub fn table_in_flow(&mut self, id: BoxId, x: i32, y: &mut i32, avail: i32, flow: &mut Flow) {
        let s = self.st(id);
        let m = self.margins(s, avail);
        flow.pending = flow.pending.collapse(Margin::of(m[0]));
        let mut top = *y + flow.pending.total();
        flow.pending = Margin::default();
        if let Some(c) = self.bfc_clear(matches!(s.clear, crate::style::Clear::Left | crate::style::Clear::Both), matches!(s.clear, crate::style::Clear::Right | crate::style::Clear::Both)) {
            if s.clear != crate::style::Clear::None {
                top = top.max(c);
            }
        }
        let bw = self.table_width(id, avail);
        let free = avail - bw - m[1].max(0) - m[3].max(0);
        let ml = match (s.margin[3].is_auto(), s.margin[1].is_auto()) {
            (true, true) => (free / 2).max(0),
            (true, false) => free.max(0),
            _ => m[3],
        };
        let h = self.table_at(id, x + ml, top, bw);
        *y = top + h;
        flow.pending = Margin::of(m[2]);
    }

    pub fn measure_table(&mut self, id: BoxId, border_w: i32) -> (i32, Option<i32>) {
        if let Some(&hit) = self.measured.get(&(id, border_w + 1_000_000)) {
            return hit;
        }
        self.dry += 1;
        let h = self.table_at(id, 0, 0, border_w);
        self.dry -= 1;
        self.measured.insert((id, border_w + 1_000_000), (h, None));
        (h, None)
    }

    /// Lays the table out with its border box at `(x, y)` and returns its border-box height.
    pub fn table_at(&mut self, id: BoxId, x: i32, y: i32, border_w: i32) -> i32 {
        let s = self.st(id);
        let t = self.collect_table(id);
        let b = Self::border(s);
        let inner_w = (border_w - b[1] - b[3]).max(0);
        let (sp_h, sp_v) = self.spacing(id);
        let collapse = s.border_collapse;
        let ncols = t.ncols;
        let mut widths = alloc::vec![0; ncols];
        if ncols > 0 {
            let (min, max) = self.column_sizes(&t, id, inner_w);
            let room = (inner_w - sp_h * (ncols as i32 + 1)).max(0);
            if s.table_fixed {
                let first: Vec<&Cell> = t.cells.iter().filter(|c| c.row == 0).collect();
                let mut fixed: Vec<Option<i32>> = alloc::vec![None; ncols];
                for c in &first {
                    let cs = self.st(c.id);
                    if c.cs == 1 && !cs.width.is_auto() {
                        fixed[c.col] = Some(len(cs.width, inner_w));
                    }
                }
                let taken: i32 = fixed.iter().flatten().sum();
                let open = fixed.iter().filter(|f| f.is_none()).count().max(1) as i32;
                for c in 0..ncols {
                    widths[c] = fixed[c].unwrap_or(((room - taken) / open).max(0));
                }
            } else {
                let sum_max: i32 = max.iter().sum();
                let sum_min: i32 = min.iter().sum();
                if sum_max <= room {
                    let extra = room - sum_max;
                    for c in 0..ncols {
                        widths[c] = max[c] + if sum_max > 0 { extra * max[c] / sum_max } else { extra / ncols as i32 };
                    }
                } else if sum_min >= room {
                    widths.clone_from(&min);
                } else {
                    let span = (sum_max - sum_min).max(1);
                    for c in 0..ncols {
                        widths[c] = min[c] + (max[c] - min[c]) * (room - sum_min) / span;
                    }
                }
            }
        }
        let col_x: Vec<i32> = {
            let mut p = Vec::new();
            let mut at = b[3] + sp_h;
            for w in &widths {
                p.push(at);
                at += w + sp_h;
            }
            p
        };
        let cell_w = |c: &Cell| widths[c.col..c.col + c.cs].iter().sum::<i32>() + sp_h * (c.cs as i32 - 1);
        // Row heights.
        let mut row_h = alloc::vec![0; t.rows.len()];
        let mut content_h: Vec<i32> = Vec::new();
        for c in &t.cells {
            let cs = self.st(c.id);
            let (exh, exv) = self.extras(cs, inner_w);
            let w = cell_w(c);
            let ch = self.measure(c.id, (w - exh).max(0)).0;
            content_h.push(ch);
            let want = match cs.height {
                Length::Px(_) => len(cs.height, 0) + if cs.border_box { 0 } else { exv },
                _ => 0,
            };
            let h = (ch + exv).max(want);
            if c.rs == 1 {
                row_h[c.row] = row_h[c.row].max(h);
            }
        }
        for (r, &row) in t.rows.iter().enumerate() {
            if let Length::Px(_) = self.st(row).height {
                row_h[r] = row_h[r].max(len(self.st(row).height, 0));
            }
        }
        for (c, &ch) in t.cells.iter().zip(&content_h) {
            if c.rs > 1 {
                let (_, exv) = self.extras(self.st(c.id), inner_w);
                let have: i32 = row_h[c.row..c.row + c.rs].iter().sum::<i32>() + sp_v * (c.rs as i32 - 1);
                if ch + exv > have {
                    row_h[c.row + c.rs - 1] += ch + exv - have;
                }
            }
        }
        let mut cursor = b[0];
        let mut cap_h = 0;
        for &cap in &t.captions {
            let (h, _) = self.measure(cap, inner_w);
            cap_h += h;
        }
        cursor += cap_h + sp_v;
        let mut row_y = Vec::new();
        for h in &row_h {
            row_y.push(cursor);
            cursor += h + sp_v;
        }
        let total_h = if t.rows.is_empty() { b[0] + b[2] + cap_h } else { cursor + b[2] };
        if self.dry > 0 {
            return total_h;
        }
        let rect = Rect { x, y, w: border_w, h: total_h };
        let faded = self.alpha;
        let _ = faded;
        if let Some(node) = self.tree.boxes[id].node {
            self.buf.rects.push(NodeRect { node, x, y, w: border_w, h: total_h });
        }
        self.emit_decor(id, rect);
        let mut cy = y + b[0];
        for &cap in &t.captions {
            let (h, _) = self.measure(cap, inner_w);
            self.layout_box_at(cap, x + b[3], cy, inner_w, Some(h), None);
            cy += h;
        }
        for (r, &row) in t.rows.iter().enumerate() {
            let rs = self.st(row);
            if rs.background >> 24 != 0 || !rs.bg_layers.is_empty() {
                let rr = Rect { x: x + b[3] + sp_h, y: y + row_y[r], w: (inner_w - 2 * sp_h).max(0), h: row_h[r] };
                self.emit_decor(row, rr);
            }
        }
        for (c, &ch) in t.cells.iter().zip(&content_h) {
            let cs = self.st(c.id);
            let (_, exv) = self.extras(cs, inner_w);
            let mut cx = x + col_x[c.col];
            let mut cw = cell_w(c);
            let mut cyy = y + row_y[c.row];
            let mut chh = row_h[c.row..c.row + c.rs].iter().sum::<i32>() + sp_v * (c.rs as i32 - 1);
            if collapse {
                let bd = Self::border(cs);
                if c.col > 0 {
                    cx -= bd[3];
                    cw += bd[3];
                }
                if c.row > 0 {
                    cyy -= bd[0];
                    chh += bd[0];
                }
            }
            let free = (chh - exv - ch).max(0);
            self.content_dy = match cs.vertical_align {
                VAlign::Middle => free / 2,
                VAlign::Bottom | VAlign::TextBottom => free,
                _ => 0,
            };
            self.layout_box_at(c.id, cx, cyy, cw, Some(chh), None);
            self.content_dy = 0;
        }
        total_h
    }
}
