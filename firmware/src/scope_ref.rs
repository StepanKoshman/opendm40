//! REF (owner 2026-12-18): a stored CH1 trace shown on the scope screen
//! for comparison. A long press on the RUN / STOP badge stops the scope (a
//! running one: its STOP capture first), takes the screen's part of the
//! record into REF (`take`, N points of volts: the mean of each point's
//! samples) and saves the record as the next SCOP%03u.DLG (scope_csv.rs,
//! the standard Save CSV; SCOP%03u.CSV on the PC); a running scope runs on
//! after it. The gallery loads any scope record as REF (`load_*`).
//!
//! REF is drawn in the GEN trace's place (Cache::gseg; MF > Display "Trace"
//! Off / GEN / REF), in time from the trigger point on the current
//! timebase and in volts on CH1's current V/div and position: a CH1 trace
//! of the same signal lies on it. Its colour is C_REF (scope_ui `c_gen`).
//! RAM: N i16 (2 KB, .sram_bss; scope::CAP gave up 1 K samples for it).

use crate::num::F32Ops;
use crate::pack10::Src;

/// Points of a REF (the screen's samples averaged per point).
pub const N: usize = 1000;

pub struct Ref {
    /// Shown (MF > Display Trace REF).
    pub on: bool,
    /// Holds a trace.
    pub ok: bool,
    /// Its file (SCOP%03u), 0 = none.
    pub num: u16,
    /// Points; seconds of point 0 from the trigger point, per point;
    /// volts per unit.
    pub n: u16,
    pub t0: f32,
    pub dt: f32,
    pub vk: f32,
    pub v: [i16; N],
    /// The last frame's window (`window`): the record's first sample on
    /// screen, samples on screen, sample rate, time-zero index.
    w_off: u32,
    w_n: u32,
    w_fs: u32,
    w_t0: u32,
}

#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut R: Ref = Ref { on: false, ok: false, num: 0, n: 0, t0: 0.0, dt: 0.0, vk: 0.0, v: [0; N], w_off: 0, w_n: 0, w_fs: 0, w_t0: 0 };

pub fn r() -> &'static mut Ref {
    // SAFETY: main loop only, no reference kept across calls.
    unsafe { &mut *core::ptr::addr_of_mut!(R) }
}

/// REF is shown (the GEN trace's colour is C_REF meanwhile).
#[inline(never)] // size
pub fn shown() -> bool {
    let r = r();
    r.on && r.ok
}

/// Each frame (scope_page sp_gen_frame): the record's part on screen.
#[inline]
pub fn window(off: usize, n: usize, fs: u32, t0: usize) {
    let r = r();
    (r.w_off, r.w_n, r.w_fs, r.w_t0) = (off as u32, n as u32, fs, t0 as u32);
}

/// The screen's part of `rec` (the last `window`) into REF: N points (or
/// one per sample when fewer), volts = `a + b * code`. False: no window.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a long press
pub fn take<S: Src + ?Sized>(rec: &S, a: f32, b: f32) -> bool {
    let r = r();
    let (off, n, fs, t0) = (r.w_off as usize, r.w_n as usize, r.w_fs, r.w_t0 as usize);
    if n < 2 || fs == 0 || off + n > rec.len() {
        return false;
    }
    let m = n.min(N);
    let per = n as f32 / m as f32;
    let mean = |j: usize| {
        let (s, e) = (off + j * n / m, (off + (j + 1) * n / m).max(off + j * n / m + 1));
        let mut sum = 0u32;
        for i in s..e {
            sum += rec.at(i) as u32;
        }
        a + b * (sum as f32 / (e - s) as f32)
    };
    let mut vmax = 1e-9f32;
    for j in 0..m {
        vmax = vmax.fmax(mean(j).abs());
    }
    r.vk = vmax / 32000.0;
    for j in 0..m {
        r.v[j] = (mean(j) / r.vk) as i16;
    }
    r.n = m as u16;
    r.dt = per / fs as f32;
    r.t0 = (off as f32 - t0 as f32 + 0.5 * per) / fs as f32;
    r.ok = true;
    r.on = true;
    true
}

/// REF on screen (`gseg`, frame rows): column i covers the frame's samples
/// `span(i)` (as the GEN trace); rows `z - volts * k` (CH1's zero row and
/// rows per volt).
pub fn cols(gseg: &mut [(i16, i16)], off: usize, n: usize, fs: u32, t0: usize, z: f32, k: f32) {
    let r = r();
    let cols = gseg.len();
    let m = r.n as usize;
    if m < 2 || fs == 0 || r.dt <= 0.0 {
        return;
    }
    let (fs, kt) = (fs as f32, 1.0 / r.dt);
    let row = |p: usize| (z - r.v[p] as f32 * r.vk * k).fclamp(-30000.0, 30000.0) as i16;
    for (i, g) in gseg.iter_mut().enumerate() {
        let (a, b) = if n >= cols {
            ((i * n / cols) as f32, ((i + 1) * n / cols).max(i * n / cols + 1) as f32)
        } else {
            let s = (n - 1) as f32 / (cols - 1) as f32;
            (i as f32 * s, (i as f32 + 1.0) * s)
        };
        let ta = (off as f32 + a - t0 as f32) / fs;
        let tb = (off as f32 + b - t0 as f32) / fs;
        let (pa, pb) = ((ta - r.t0) * kt, (tb - r.t0) * kt);
        if pb < 0.0 || pa > (m - 1) as f32 {
            continue;
        }
        let ia = (pa.fmax(0.0) as usize).min(m - 1);
        let ib = ((pb + 1.0).fmax(0.0) as usize).min(m - 1);
        let (mut lo, mut hi) = (i16::MAX, i16::MIN);
        for p in ia..=ib.max(ia) {
            let w = row(p);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        *g = (lo, hi);
    }
}
