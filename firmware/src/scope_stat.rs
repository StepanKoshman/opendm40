//! Statistics of the scope measurements (owner 2026-12-18; per cell
//! 2026-12-19): a tap on a measurement cell of the bar shows the minimum,
//! maximum and mean of its last `len` values (a sliding window, 2..=MAX, MF
//! > Settings "Stat") in a translucent box above the cell
//! (ui_stat.rs); a tap again hides it. Each cell has its own (owner
//! 2026-12-19: turning on another cell kept the first one off), so any of
//! the cells can show it at once. One value per measurement update (~300
//! ms, finite values only); also while CH2 streams (owner: with CH1 + CH2
//! the box stayed empty; region C code, a seldom call: link-native.x).
//!
//! RAM: the windows in .sram_bss (2 KB: scope::CAP gave 1 K samples), the
//! rest in the backup SRAM (.bkp_bss).

use crate::num::F32Ops;
use crate::scope_ui::Txt;

/// Largest window.
pub const MAX: usize = 100;
/// The window's default length.
pub const DEF: u8 = 20;
/// Cells with statistics (scope_ui::meas_cells, wide view).
pub const CELLS: usize = 5;

#[derive(Clone, Copy)]
pub struct Cell {
    /// Shown, and the selection byte it shows.
    pub on: bool,
    pub sel: u8,
    /// Values held, the next slot.
    n: u8,
    i: u8,
    /// The box's lines (Max / Min / Avg / n) and the changed ones (bits).
    pub txt: [Txt; 4],
    pub dirty: u8,
}

impl Cell {
    const OFF: Cell = Cell { on: false, sel: 0, n: 0, i: 0, txt: [Txt::EMPTY; 4], dirty: 0 };

    fn set(&mut self, j: usize, t: Txt) {
        if self.txt[j].as_str() != t.as_str() {
            self.txt[j] = t;
            self.dirty |= 1 << j;
        }
    }
}

pub struct Stat {
    /// Window length (0: DEF).
    len: u8,
    pub c: [Cell; CELLS],
}

#[cfg_attr(target_os = "none", link_section = ".bkp_bss")]
static mut S: Stat = Stat { len: 0, c: [Cell::OFF; CELLS] };

static mut V: [[f32; MAX]; CELLS] = [[0.0; MAX]; CELLS];

pub fn st() -> &'static mut Stat {
    // SAFETY: main loop only, no reference kept across calls.
    unsafe { &mut *core::ptr::addr_of_mut!(S) }
}

/// The window's length.
pub fn len() -> u8 {
    match st().len {
        0 => DEF,
        l => l,
    }
}

#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap / a setting
pub fn set_len(l: u8) {
    let s = st();
    s.len = l.clamp(2, MAX as u8);
    let l = s.len;
    for c in s.c.iter_mut() {
        c.n = c.n.min(l);
        c.i %= l;
    }
}

/// Any cell shows statistics.
pub fn any() -> bool {
    st().c.iter().any(|c| c.on)
}

/// Cell `k` (0..CELLS) of item `sel`: shown, or hidden when it is shown.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap / a setting
pub fn toggle(k: u8, sel: u8) {
    let Some(c) = st().c.get_mut(k as usize) else { return };
    if c.on {
        c.on = false;
    } else {
        *c = Cell { on: true, sel, ..Cell::OFF };
    }
    c.dirty = 0xf;
}

/// Cell `k` hidden.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap / a setting
pub fn off(k: usize) {
    if let Some(c) = st().c.get_mut(k) {
        if c.on {
            c.on = false;
            c.dirty = 0xf;
        }
    }
}

/// Every cell hidden.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap / a setting
pub fn off_all() {
    for k in 0..CELLS {
        off(k);
    }
}

/// A new value of cell `k`'s item; `fmt` writes a value in its unit.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
pub fn push(k: usize, v: f32, fmt: &dyn Fn(&mut [u8; 24], f32) -> usize) {
    let l = len();
    let Some(c) = st().c.get_mut(k) else { return };
    if !c.on || !v.is_finite() {
        return;
    }
    // SAFETY: main loop only.
    let w = unsafe { &mut (*core::ptr::addr_of_mut!(V))[k] };
    w[c.i as usize % MAX] = v;
    c.i = (c.i + 1) % l;
    c.n = (c.n + 1).min(l);
    let (mut lo, mut hi, mut sum) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f32);
    for &x in &w[..c.n as usize] {
        lo = lo.fmin(x);
        hi = hi.fmax(x);
        sum += x;
    }
    let mut b = [0u8; 24];
    for (j, (name, x)) in [("Max ", hi), ("Min ", lo), ("Avg ", sum / c.n as f32)].into_iter().enumerate() {
        let mut t = Txt::new(name);
        let n = fmt(&mut b, x);
        t.push(core::str::from_utf8(&b[..n]).unwrap_or("--"));
        c.set(j, t);
    }
    let mut t = Txt::new("n ");
    let mut d = [0u8; 16];
    t.push(crate::dmm::format(&mut d, c.n as f32, 0));
    t.push("/");
    t.push(crate::dmm::format(&mut d, l as f32, 0));
    c.set(3, t);
}
