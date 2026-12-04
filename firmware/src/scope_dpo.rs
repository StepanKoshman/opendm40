//! Digital phosphor (Display > Persist DPO / HOT, feature `dpo`): CH1's
//! trace as a hit intensity per graph cell, drawn by `scope_ui::Graph::flush`
//! in a brightness (DPO) or heat (HOT) ramp of 60 shades.
//!
//! Cells (owner 2026-11-29, "pixel brightness", variant B): one column x 2
//! frame rows (NC = 140 a column; before, 8-row cells with 8-bit counts and
//! a lit bit per row, whose shared brightness showed as steps). Each cell
//! is a 4-bit logarithmic counter: state s stands for about 1.5^(s - 1)
//! hits (`V`, s 1..15: 1 .. 290 hits), so 4 bits span a rare single event
//! to a saturated core. A hit of weight w moves the state to the value
//! v(s) + w, rounded at random between the two nearest states (an unbiased
//! counter); the decay takes the value down by e^(-dt / tau), as whole
//! state steps at random (`STEP`: 1 / ln 1.5 steps per tau).
//!
//! Hits (`hit`): a column's trace span from its lowest to its highest
//! sample, in 1/16 frame rows from the 10-bit codes (scope_page.rs
//! sp_dpo_hits: sub-row positions, no rounding to whole rows), as a brush
//! one row high: each cell gets the brush's overlap with it, weighted
//! 1 / span length (at least 1 / 6 row: a steep edge is dim, as on an
//! analog screen, a level held long is bright), W in all for a shown frame.
//! A further triggered screen of the record (`main` false) only lights the
//! dark cells, with W / 2: a rare event shows at once and the shares stay
//! those of the shown frames.
//!
//! A pixel (`get_px`): 3 x its cell's state + the state of the neighbour
//! cell on its side (the cell's own when that one is dark), 0..60: the
//! brightness grades over the rows, a row next to a lit cell glows at a
//! quarter (the anti-aliased edge), a thin trace keeps its full level.
//!
//! Code: the per-pixel `get_px`, the per-span `hit` and the repaint
//! bookkeeping in region B; the per-frame `begin` / `decay` and the
//! per-flush `colours` in region C (link-native.x: the phosphor never runs
//! with an AD2 stream; their loops stay in the flash cache).
//!
//! Memory: NCOL x 70 bytes (two cells a byte, 27 930 B) in the tail of the
//! scope's record buffer, lent only while the phosphor is shown
//! (scope::dpo_tail: the rings are 14 K samples shorter then; roll and
//! Persist other than DPO / HOT keep the whole record). `attach` takes it
//! each render.

use crate::lcd::Color;
use crate::scope_ui as su;

pub const ENABLED: bool = cfg!(feature = "dpo") || cfg!(not(target_os = "none"));
/// Cells per column (2 frame rows each: frame rows 1..280).
pub const NC: usize = 140;
const PER: usize = NC / 2;
const BYTES: usize = if ENABLED { su::NCOL * PER } else { 0 };
/// Colour levels (0: none; `colours`).
pub const NLV: usize = 61;
/// A shown frame's hit weight (x 256): its core settles near the top state
/// at the 1 s decay and ~25 frames / s (12 x 25 = 300 hits: state 15).
const W: u32 = 12 * 256;
/// Hits (x 256) state s stands for: 256 x 1.5^(s - 1).
const V: [u32; 16] = [0, 256, 384, 576, 864, 1296, 1944, 2916, 4374, 6561, 9842, 14762, 22143, 33215, 49823, 74734];
/// State steps per tau (x 65536): 1 / ln 1.5.
const STEP: u64 = 161_617;
/// Display > Decay: the counts' time constant (ms; 0 = INF, no decay) and
/// its names; index 3 (1 s) is the default (0.1 s: owner 2026-11-22, 0.2 s:
/// 2026-11-28).
pub const DECAY_MS: [u32; 7] = [100, 200, 300, 1000, 3000, 10_000, 0];
pub const DECAY_NAMES: [&str; 7] = ["0.1s", "0.2s", "0.3s", "1s", "3s", "10s", "INF"];
/// The default's index (1 s).
pub const DECAY_DEF: u8 = 3;

pub struct Dpo {
    /// The cells (BYTES at scope::dpo_tail; null: not lent) and the claim
    /// they were zeroed for.
    cnt: *mut u8,
    gen: u32,
    /// Per column: cells to repaint (first, last + 1; last + 1 == 0: none,
    /// so the all-zero .sram_bss start is "nothing").
    dirty: [(u8, u8); su::NCOL],
    any: bool,
    /// The time (ms) of the last decay.
    t_fade: u32,
    /// Frame height the cells were taken at (another view: start over).
    h: i16,
    /// The random state (xorshift32; 0 at reset: seeded on first use).
    rng: u32,
    /// sp_frame fed this frame's hits (`fed`).
    fed: bool,
}

#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut D: Dpo = Dpo { cnt: core::ptr::null_mut(), gen: 0, dirty: [(0, 0); su::NCOL], any: false, t_fade: 0, h: 0, rng: 0, fed: false };
/// The host tools' cells (no scope buffer there).
#[cfg(not(target_os = "none"))]
static mut HOST: [u8; BYTES] = [0; BYTES];
#[cfg(target_os = "none")]
const _: () = assert!(BYTES <= crate::scope::DPO_K * 2);

fn d() -> &'static mut Dpo {
    // SAFETY: main loop only (the scope page and its graph flush).
    unsafe { &mut *core::ptr::addr_of_mut!(D) }
}

/// 16 random bits.
#[inline(always)]
fn rnd(s: &mut Dpo) -> u32 {
    let mut x = if s.rng == 0 { 0x9E37_79B9 } else { s.rng };
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    s.rng = x;
    x >> 16
}

/// Cells changed this frame (DBG:PROF? "#dcell").
static NCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[inline]
fn mark(dt: &mut (u8, u8), b: usize) {
    if cfg!(feature = "dbg-prof") {
        NCH.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    if dt.1 == 0 {
        *dt = (b as u8, b as u8 + 1);
    } else {
        dt.0 = dt.0.min(b as u8);
        dt.1 = dt.1.max(b as u8 + 1);
    }
}

/// The cells' memory (null: none).
#[inline]
fn cntp() -> *mut u8 {
    #[cfg(not(target_os = "none"))]
    {
        core::ptr::addr_of_mut!(HOST) as *mut u8
    }
    #[cfg(target_os = "none")]
    {
        d().cnt
    }
}

/// The cells (NCOL x PER bytes), while lent.
fn cells() -> Option<&'static mut [u8]> {
    let p = cntp();
    // SAFETY: BYTES at scope::dpo_tail while lent (main loop only).
    (!p.is_null() && ENABLED).then(|| unsafe { core::slice::from_raw_parts_mut(p, BYTES) })
}

#[inline(always)]
fn get(m: &[u8], i: usize, c: usize) -> u8 {
    m[i * PER + c / 2] >> (4 * (c & 1)) & 15
}

#[inline(always)]
fn put(m: &mut [u8], i: usize, c: usize, s: u8) {
    let k = i * PER + c / 2;
    let sh = 4 * (c & 1);
    m[k] = m[k] & !(15 << sh) | s << sh;
}

/// The scope's loan (scope::dpo_tail, each render): none: no cells; a new
/// claim: the cells start dark.
pub fn attach(mem: Option<(*mut u8, u32)>) {
    let s = d();
    match mem {
        None => s.cnt = core::ptr::null_mut(),
        Some((p, g)) => {
            if s.cnt != p || s.gen != g {
                s.cnt = p;
                s.gen = g;
                // SAFETY: as `cells`.
                unsafe { core::ptr::write_bytes(p, 0, BYTES) };
                s.dirty = [(0, 0); su::NCOL];
                s.any = false;
            }
        }
    }
}

/// Colour level (0..60) of frame row `fy` in column `i` (0: none).
#[inline]
pub fn get_px(i: usize, fy: i16) -> u8 {
    let p = cntp();
    let r = fy as i32 - 1;
    if !ENABLED || p.is_null() || i >= su::NCOL || !(0..2 * NC as i32).contains(&r) {
        return 0;
    }
    let c = r as usize / 2;
    // SAFETY: i * PER + c / 2 < BYTES (i < NCOL, c < NC); the neighbour
    // checked against 0 / NC.
    let at = |c: usize| unsafe { *p.add(i * PER + c / 2) >> (4 * (c & 1)) & 15 };
    let own = at(c);
    let nb = if r & 1 == 0 {
        if c > 0 { at(c - 1) } else { 0 }
    } else if c + 1 < NC {
        at(c + 1)
    } else {
        0
    };
    if own == 0 {
        nb
    } else {
        3 * own + if nb == 0 { own } else { nb }
    }
}

/// Forget every cell (settings changed, mode off); the columns that had
/// any are repainted.
#[inline(never)] // .cold (link-native.x): a settings change only
pub fn clear() {
    if !ENABLED {
        return;
    }
    let Some(m) = cells() else {
        return;
    };
    let s = d();
    for i in 0..su::NCOL {
        let col = &mut m[i * PER..(i + 1) * PER];
        let lo = col.iter().position(|&b| b != 0);
        if let Some(lo) = lo {
            let hi = col.iter().rposition(|&b| b != 0).unwrap_or(lo);
            col.fill(0);
            mark(&mut s.dirty[i], 2 * lo);
            mark(&mut s.dirty[i], 2 * hi + 1);
            s.any = true;
        }
    }
}

/// Graph row `r` (0..278, fractional: the code's own position) as a frame
/// row x 16 for a frame `h` high (scope_ui::trace_fy without its rounding).
#[inline]
pub fn row16(h: i16, r: f32) -> i32 {
    16 + (r.clamp(0.0, 278.0) * ((h as i32 - 3) * 16) as f32 / 278.0) as i32
}

/// A new frame: a frame of another height starts over; every cell decays
/// by the time since the last frame (`tau` ms, 0: INF). Before its `hit`s.
#[inline(never)] // .cold (link-native.x): per frame / flush, never with a stream
pub fn begin(h: i16, now: u32, tau: u32) {
    let Some(m) = cells() else {
        return;
    };
    NCH.store(0, core::sync::atomic::Ordering::Relaxed);
    if d().h != h {
        clear();
        d().h = h;
    }
    let s = d();
    let dt = now.wrapping_sub(s.t_fade);
    s.t_fade = now;
    if tau != 0 && dt != 0 {
        decay(m, s, ((dt as u64 * STEP / tau as u64).min(15 << 16)) as u32);
    }
}

/// Every cell down by `k` / 65536 state steps on average (whole steps at
/// random: the fraction is the chance of one more).
#[inline(never)] // .cold (link-native.x): per frame / flush, never with a stream
fn decay(m: &mut [u8], s: &mut Dpo, k: u32) {
    for i in 0..su::NCOL {
        for j in 0..PER {
            let b = m[i * PER + j];
            if b == 0 {
                continue;
            }
            let mut nb = 0u8;
            for h in 0..2 {
                let st = b >> (4 * h) & 15;
                let mut ns = st;
                if st != 0 {
                    let n = (k + rnd(s)) >> 16;
                    ns = st.saturating_sub(n.min(15) as u8);
                    if ns != st {
                        mark(&mut s.dirty[i], 2 * j + h);
                        s.any = true;
                    }
                }
                nb |= ns << (4 * h);
            }
            m[i * PER + j] = nb;
        }
    }
}

/// Add `w` (hits x 256) to the cell of state `st`: the new state, rounded
/// at random between the two nearest (an unbiased log counter).
#[inline]
fn add(s: &mut Dpo, st: u8, w: u32) -> u8 {
    let v = V[st as usize] + w;
    let mut n = st as usize;
    while n < 15 && V[n + 1] <= v {
        n += 1;
    }
    if n < 15 && ((v - V[n]) << 16) / (V[n + 1] - V[n]) > rnd(s) {
        n += 1;
    }
    n as u8
}

/// A trace over column `i` from frame row `a16` to `b16` (x 16, a16 <=
/// b16; the brush's top edges): the shown frame's (`main`) or a further
/// screen of the record (dark cells only, half the weight).
pub fn hit(i: usize, a16: i32, b16: i32, main: bool) {
    let Some(m) = cells() else {
        return;
    };
    let s = d();
    if i >= su::NCOL || a16 > b16 {
        return;
    }
    // The brush [a16, b16 + 16) within frame rows 1 ..= h - 2 (and the cells).
    let top = 16;
    let bot = 16 * (s.h as i32 - 1).min(2 * NC as i32 + 1);
    let (lo, hi) = (a16.max(top), (b16 + 16).min(bot));
    if lo >= hi {
        return;
    }
    let len = (b16 + 16 - a16).clamp(16, 96) as u32;
    let w = if main { W } else { W / 2 };
    // Cell c: frame rows 2c + 1, 2c + 2, i.e. [32 c + 16, 32 c + 48).
    let (c0, c1) = (((lo - 16) / 32) as usize, ((hi - 17) / 32) as usize);
    for c in c0..=c1.min(NC - 1) {
        let (ca, cb) = (32 * c as i32 + 16, 32 * c as i32 + 48);
        let ov = (hi.min(cb) - lo.max(ca)).max(0) as u32;
        let st = get(m, i, c);
        if ov == 0 || (!main && st != 0) {
            continue;
        }
        let ns = add(s, st, w * ov / len);
        if ns != st {
            put(m, i, c, ns);
            mark(&mut s.dirty[i], c);
            s.any = true;
        }
    }
}

/// sp_frame fed this frame's hits from the record (sub-row positions):
/// sp_render then skips its whole-row ones. Taken: reset.
pub fn set_fed() {
    d().fed = true;
}

pub fn take_fed() -> bool {
    core::mem::replace(&mut d().fed, false)
}

/// One fresh frame from whole frame rows (`tr`: CH1's per column, EMPTY:
/// none; the comparator / sin(x)/x frames and the host tools): `begin`,
/// then each column's span as hits.
#[inline(never)] // .cold (link-native.x): per frame / flush, never with a stream
pub fn frame(tr: &[(i16, i16); su::NCOL], h: i16, now: u32, tau: u32) {
    begin(h, now, tau);
    for (i, &(a, b)) in tr.iter().enumerate() {
        if a <= b {
            hit(i, 16 * a as i32, 16 * b as i32, true);
        }
    }
    #[cfg(all(target_os = "none", feature = "dbg-prof"))]
    crate::prof::add(crate::prof::NCELL, NCH.load(core::sync::atomic::Ordering::Relaxed).saturating_mul(200));
}

/// Any column to repaint.
#[inline]
pub fn any() -> bool {
    ENABLED && d().any
}

/// The frame rows of column `i` to repaint (taken: reset): the changed
/// cells' rows and the next row on each side (`get_px` blends them in).
#[inline]
pub fn take(i: usize) -> Option<(i16, i16)> {
    if !ENABLED {
        return None;
    }
    let dt = &mut d().dirty[i];
    if dt.1 == 0 {
        return None;
    }
    let r = ((2 * dt.0 as i16).max(1), 2 * dt.1 as i16 + 1);
    *dt = (0, 0);
    Some(r)
}

/// Nothing to repaint (the phosphor is not shown).
pub fn discard() {
    if ENABLED {
        let s = d();
        s.dirty = [(0, 0); su::NCOL];
        s.any = false;
    }
}

/// Every column painted: nothing left to repaint.
pub fn done() {
    if ENABLED {
        d().any = false;
    }
}

/// DPO level 1..60 -> the trace colour's share over the fill (/ 255):
/// 255 x min(1, 1.6 k / 60)^0.55 (owner 2026-12-04: the trace too dim at
/// full Brightness with the linear 40..255; now the upper levels, a held
/// trace's, are at full colour, the rare ones still dim).
const DPO_A: [u8; 60] = [
    35, 51, 64, 74, 84, 93, 101, 109, 116, 123, 130, 136, 142, 148, 154, 160, 165, 170, 175, 180, 185, 190, 195, 199, 204, 208, 213, 217, 221, 226, 230, 234,
    238, 242, 246, 249, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
];

/// Level -> colour: `heat` false: the trace colour (Display > Brightness
/// applied) over the graph fill, `DPO_A`; true: the heat ramp (blue .. white),
/// each step between two of its colours blended.
#[inline(never)] // .cold (link-native.x): per frame / flush, never with a stream
pub fn colours(trace: Color, heat: bool) -> [Color; NLV] {
    let mut t = [su::C_FILL; NLV];
    // Blue, azure, cyan, green, yellow, orange, pale yellow, white (owner
    // 2026-11-20: less red, white on top).
    const HEAT: [Color; 8] = [0x001f, 0x02bf, 0x07ff, 0x07e0, 0xffe0, 0xfd20, 0xfff0, 0xffff];
    for (c, o) in t.iter_mut().enumerate().skip(1) {
        let k = (c - 1) as u32; // 0..59
        *o = if heat {
            let p = k * 7 * 256 / 59;
            let (j, f) = ((p >> 8) as usize, (p & 255) as u8);
            if j >= 7 { HEAT[7] } else { su::blend565(HEAT[j + 1], HEAT[j], f) }
        } else {
            su::blend565(trace, su::C_FILL, DPO_A[k as usize])
        };
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The log counter is unbiased: many hits of weight w average to the
    /// value they add.
    #[test]
    fn counter_unbiased() {
        let s = d();
        s.rng = 1;
        let mut tot = 0f64;
        for _ in 0..20000 {
            let st = add(s, 5, 300);
            tot += V[st as usize] as f64;
        }
        let mean = tot / 20000.0;
        let want = (V[5] + 300) as f64;
        assert!((mean - want).abs() / want < 0.02, "{mean} vs {want}");
        assert_eq!(add(s, 15, 100_000), 15);
        assert_eq!(add(s, 0, 256), 1);
    }
}
