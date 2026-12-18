//! Statistics of one scope measurement (owner 2026-12-18): a tap on a
//! measurement cell of the bar shows the minimum, maximum and mean of its
//! last `len` values (a sliding window, 2..=MAX, MF > Settings "Stat") in a
//! translucent box above the cell (scope_ui `stat_box`); a tap again, or
//! another selection, hides it. One value per measurement update (~300 ms,
//! finite values only).
//!
//! RAM: the window in the backup SRAM (.bkp_bss, ~0.5 KB; the main SRAM is
//! at its floor).

use crate::scope_ui::Txt;

/// Largest window.
pub const MAX: usize = 100;
/// The window's default length.
pub const DEF: u8 = 20;

pub struct Stat {
    /// The cell (1..=5; 0: off) and the selection byte it showed.
    pub k: u8,
    pub sel: u8,
    /// Window length (0: DEF), values held, the next slot.
    len: u8,
    n: u8,
    i: u8,
    v: [f32; MAX],
    /// The box's lines (Max / Min / Avg / n) and whether they changed.
    pub txt: [Txt; 4],
    pub dirty: bool,
}

#[cfg_attr(target_os = "none", link_section = ".bkp_bss")]
static mut S: Stat = Stat { k: 0, sel: 0, len: 0, n: 0, i: 0, v: [0.0; MAX], txt: [Txt::EMPTY; 4], dirty: false };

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

pub fn set_len(l: u8) {
    let s = st();
    s.len = l.clamp(2, MAX as u8);
    s.n = s.n.min(s.len);
    s.i %= s.len;
}

/// Show cell `k` (0..5) of item `sel`, or hide it when it is shown.
pub fn toggle(k: u8, sel: u8) {
    let s = st();
    if s.k == k + 1 {
        s.k = 0;
    } else {
        s.k = k + 1;
        s.sel = sel;
        s.n = 0;
        s.i = 0;
        s.txt = [Txt::EMPTY; 4];
    }
    s.dirty = true;
}

pub fn off() {
    let s = st();
    if s.k != 0 {
        s.k = 0;
        s.dirty = true;
    }
}

/// A new value of the shown item; `fmt` writes a value in its unit.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
pub fn push(v: f32, fmt: &dyn Fn(&mut [u8; 24], f32) -> usize) {
    let s = st();
    if s.k == 0 || !v.is_finite() {
        return;
    }
    let l = len();
    s.v[s.i as usize % MAX] = v;
    s.i = (s.i + 1) % l;
    s.n = (s.n + 1).min(l);
    let (mut lo, mut hi, mut sum) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f32);
    for &x in &s.v[..s.n as usize] {
        lo = lo.min(x);
        hi = hi.max(x);
        sum += x;
    }
    let mut b = [0u8; 24];
    for (j, (name, x)) in [("Max ", hi), ("Min ", lo), ("Avg ", sum / s.n as f32)].into_iter().enumerate() {
        let mut t = Txt::new(name);
        let k = fmt(&mut b, x);
        t.push(core::str::from_utf8(&b[..k]).unwrap_or("--"));
        s.txt[j] = t;
    }
    let mut t = Txt::new("n ");
    let mut c = [0u8; 16];
    t.push(crate::dmm::format(&mut c, s.n as f32, 0));
    t.push("/");
    t.push(crate::dmm::format(&mut c, l as f32, 0));
    s.txt[3] = t;
    s.dirty = true;
}
