//! The statistics boxes (scope_stat.rs) on the scope graph: 4 text lines
//! above a measurement cell, the graph seen through them, dimmed.
//!
//! The boxes are holes of the graph (`Graph::flush` paints around them).
//! What the flush would have painted there is noted here (`note`: per
//! column, by half text lines) and painted by `paint_all` after it: only
//! those columns, only those rows. Until 2026-12-23 every flush that drew
//! anything repainted the boxes whole, ~17 ms each on the device model: a
//! frame painted in a dozen slices (`FLUSH_BUDGET`; the slower the
//! timebase, the more rows change) took a second and more with a few boxes
//! on (owner: the trace drawn visibly, column by column).

use super::*;

/// The boxes' top row and height (`stat_rect`).
const Y: i16 = 300 - 62;
const H: i16 = 60;
/// Rows of a text line.
const LH: i16 = 15;
/// The widest text a box holds (the narrowest box: 94 px).
#[cfg(test)]
pub const STAT_TXT_MAX: i16 = 94 - 4;
/// The graph's opacity under a box (of 255).
const DIM: u8 = 110;
/// Whole text lines painted in one call at most (~0.5 ms each); the rest
/// on the next passes. The host has one pass per picture: all.
const LINES: usize = if cfg!(target_os = "none") { 2 } else { usize::MAX };
/// Estimated cycles to paint a half line of one column (`note`).
const COST: u32 = 700;

/// The graph columns' half lines to paint (bit b: `half(b)`). In SRAM: CPU
/// only, the TCM's .bss is the stack's.
#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut UNDER: [u8; NCOL] = [0; NCOL];

fn under() -> &'static mut [u8; NCOL] {
    // SAFETY: main loop only, no reference kept across calls.
    unsafe { &mut *core::ptr::addr_of_mut!(UNDER) }
}

/// The box above measurement cell `k`: 4 lines of the bar's 12 px font, the
/// cell's width.
pub fn stat_rect(k: usize) -> Rect {
    let st = meas_step();
    rect(MEAS_X + st * k as i16, Y, if wide() { st - 1 } else { st - 2 }, H)
}

/// The half lines screen rows y0..=y1 touch.
#[inline]
fn bits(y0: i16, y1: i16) -> u8 {
    let (a, b) = ((y0 - Y).max(0), (y1 - Y).min(H - 1));
    if a > b {
        return 0;
    }
    let f = |r: i16| 2 * (r / LH) + (r % LH >= 8) as i16;
    (0xffu8 << f(a)) & (0xffu8 >> (7 - f(b)))
}

impl Graph {
    /// Any box shown.
    #[inline]
    pub(super) fn stat_on(&self) -> bool {
        self.holes[H_STAT..].iter().any(|h| h.is_some())
    }

    /// Screen rows y0..=y1 of graph column `i` (0..NCOL) changed: noted
    /// where a box covers them. Returns the cycles painting it will take.
    #[inline(never)] // size
    pub(super) fn stat_note(&self, i: usize, y0: i16, y1: i16) -> u32 {
        let b = bits(y0, y1);
        let (s0, s1) = (scol(i as i16 + 1), scol(i as i16 + 2) - 1);
        if b == 0 || !self.holes[H_STAT..].iter().flatten().any(|r| s1 >= r.x && s0 < r.x + r.w) {
            return 0;
        }
        under()[i] |= b;
        b.count_ones() * COST
    }

    /// `stat_note` of a screen rect: something was drawn over the boxes.
    #[inline(never)] // size
    pub(super) fn stat_over(&self, r: Rect) {
        if self.stat_on() {
            for fx in lcol(r.x).max(1)..=lcol(r.x + r.w - 1).min(NCOL as i16) {
                self.stat_note(fx as usize - 1, r.y, r.y + r.h - 1);
            }
        }
    }
}

/// The flushed graph's pixels (`Graph::flush`'s rule without the markers).
struct Look<'a> {
    g: &'a Graph,
    rows: &'static [u8; 320],
    dcol: [Color; crate::scope_dpo::NLV],
}

/// One screen column of it.
struct Col {
    /// Graph column (0..NCOL).
    i: usize,
    /// Math, CH1, CH2, GEN, persistence rows and colours.
    t: [((i16, i16), Color); 5],
    v: Option<Color>,
    /// `col_classes`.
    cm: u8,
}

impl<'a> Look<'a> {
    #[inline(never)]
    fn of(g: &'a Graph) -> Look<'a> {
        let d = &g.d_deco;
        let dcol = if g.d_dpo != 0 { crate::scope_dpo::colours(d.trace, g.d_dpo == 2) } else { [C_FILL; crate::scope_dpo::NLV] };
        Look { g, rows: row_classes(d.fh, &d.h), dcol }
    }

    /// Screen column `x` of graph column `fx` (None: beside the columns).
    fn col(&self, x: i16, fx: i16) -> Option<Col> {
        if !(1..=NCOL as i16).contains(&fx) {
            return None;
        }
        let (g, d) = (self.g, &self.g.d_deco);
        let i = fx as usize - 1;
        // The wide graph's second px of a column (`flush`).
        let shadow = x != scol(fx);
        Some(Col {
            i,
            t: [(g.d_ma[i], d.math), (g.d_tr[i], d.trace), (g.d_c2[i], c_ch2()), (g.d_gn[i], c_gn()), (g.d_ps[i], d.half)],
            v: if shadow { None } else { d.v.iter().flatten().find(|l| l.fx == fx).map(|l| l.col) },
            cm: if shadow { R_CY } else { col_classes(fx) },
        })
    }

    fn px(&self, c: &Col, y: i16) -> Color {
        let d = &self.g.d_deco;
        let (fx, fy) = (c.i as i16 + 1, y - d.top);
        for (k, &((a, b), col)) in c.t.iter().enumerate() {
            if k == 4 && self.g.d_dpo != 0 {
                let l = crate::scope_dpo::get_px(c.i, fy);
                if l != 0 {
                    return self.dcol[l as usize];
                }
            }
            if fy >= a && fy <= b {
                return col;
            }
        }
        if let (Some(v), true) = (c.v, fy & 1 == 1 && fy <= d.fh - 4) {
            return v;
        }
        let rc = self.rows[fy as usize % 320];
        if rc & R_LINE != 0 {
            for l in d.h.iter().flatten() {
                if l.fy == fy && fx <= 397 && (l.solid || fx % 2 == 1) {
                    return l.col;
                }
            }
        }
        if (rc | R_ALL) & c.cm != 0 { d.grid } else { C_FILL }
    }
}

/// The boxes brought up to date: the lines whose text changed (a new box:
/// all; `LINES` a call), and what was noted under them. Last in `update`:
/// over the graph and the tabs.
#[inline(never)]
pub(super) fn paint_all(g: &Graph) {
    let u = under();
    let strip = lcd::in_strip();
    let mut look = None;
    let mut left = LINES;
    for (k, c) in crate::scope_stat::st().c.iter_mut().enumerate() {
        let Some(r) = g.holes[H_STAT + k] else { continue };
        let (i0, i1) = (lcol(r.x).max(1) as usize - 1, lcol(r.x + r.w - 1).min(NCOL as i16) as usize);
        let und = u[i0..i1].iter().fold(0, |a, &b| a | b);
        for j in 0..4usize {
            let whole = strip || (left > 0 && c.dirty & 1 << j != 0);
            if whole {
                left = left.saturating_sub(1);
                c.dirty &= !(1 << j);
            }
            let y = r.y + LH * j as i16;
            if (whole || und >> (2 * j) & 3 != 0) && lcd::rows_hit(y, y + LH - 1) {
                line(look.get_or_insert_with(|| Look::of(g)), r, j as i16, c.txt[j].as_str(), whole, u);
            }
        }
    }
    u.fill(0);
}

/// Line `j` of the box `r`: whole, or the columns' noted halves of it.
/// One Ink on the stack (tools/stack-depth: `update` is on the deepest
/// path).
#[inline(never)]
fn line(look: &Look, r: Rect, j: i16, txt: &str, whole: bool, u: &[u8; NCOL]) {
    let y0 = r.y + LH * j;
    // 2 px in: the widest texts ("Max -0.01deg", 90 px) clear the ring.
    let ink = Ink::new(sf::SC_F12, rect(r.x + 2, y0 + 2, r.w - 4, 13), txt, 1, 0);
    // The pixel of a column: the text, the ring in the bar's frame colour,
    // the graph dimmed to ~40 %; outside the round corners as it is.
    let px = |c: &Option<Col>, edge: bool, x: i16, y: i16| -> (Color, u16) {
        if let Some(gl) = ink.at(x, y) {
            return (C_WHITE, tag(2, gl));
        }
        let bg = c.as_ref().map_or(C_FILL, |c| look.px(c, y));
        if edge || y == r.y || y == r.y + r.h - 1 {
            if !in_rbox(r, 5, 0x0f, x, y) {
                return (bg, 0);
            }
            if on_ring(r, 5, 0x0f, x, y) {
                return (C_FRAME, tag(1, 0));
            }
        }
        (blend565(bg, 0x0000, DIM), 0)
    };
    let edge = |x: i16| x < r.x + 6 || x >= r.x + r.w - 6;
    if whole && (lcd::in_strip() || cfg!(not(target_os = "none"))) {
        // By rows: a strip's; on the host for the layout check's probes.
        paint(rect(r.x, y0, r.w, LH), &[(K_SHAPE, C_BAR), (K_TEXT, C_BAR)], |x, y| px(&look.col(x, lcol(x)), edge(x), x, y));
        return;
    }
    // The pinch bubble lies over the boxes: cut out (it is drawn after).
    let bub = look.g.holes[H_BUBBLE];
    let mut fx = lcol(r.x);
    for x in r.x..r.x + r.w {
        while fx < GW && scol(fx + 1) <= x {
            fx += 1;
        }
        let b = if whole {
            3
        } else if (1..=NCOL as i16).contains(&fx) {
            u[fx as usize - 1] >> (2 * j) & 3
        } else {
            0
        };
        if b == 0 {
            continue;
        }
        let c = look.col(x, fx);
        let (a, e) = (y0 + if b & 1 != 0 { 0 } else { 8 }, y0 + if b & 2 != 0 { LH - 1 } else { 7 });
        let cut = bub.filter(|o| x >= o.x && x < o.x + o.w).map_or((e + 1, e), |o| (o.y, o.y + o.h - 1));
        for (a, e) in [(a, e.min(cut.0 - 1)), (a.max(cut.1 + 1), if cut.0 > e { a - 1 } else { e })] {
            if a > e {
                continue;
            }
            lcd::set_window(x as u16, a as u16, x as u16, e as u16);
            for y in a..=e {
                lcd::data_panel(px(&c, edge(x), x, y).0);
            }
        }
    }
}
