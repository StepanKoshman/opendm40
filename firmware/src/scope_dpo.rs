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
/// `levels`' rows: by frame row, 0 and the two past the last cell too.
pub const ROWS: usize = 2 * NC + 3;
/// Colour levels (0: none; `colours`).
pub const NLV: usize = 61;
/// A shown frame's hit weight (x 256): its core settles near the top state
/// at the 1 s decay and ~25 frames / s (12 x 25 = 300 hits: state 15).
const W: u32 = 12 * 256;
/// The frame interval (ms) below which the weight goes down with it (the
/// brightness stays that of 50 frames / s), and the least one between two
/// decays.
const DT: u32 = 20;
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
    /// The times (ms) of the last decay and of the last frame.
    t_fade: u32,
    t_hit: u32,
    /// This frame's hit weight (`W`, less above 50 frames / s).
    w: u32,
    /// Frame height the cells were taken at (another view: start over).
    h: i16,
    /// The random state (xorshift32; 0 at reset: seeded on first use).
    rng: u32,
    /// sp_frame fed this frame's hits (`fed`).
    fed: bool,
}

#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut D: Dpo = Dpo { cnt: core::ptr::null_mut(), gen: 0, dirty: [(0, 0); su::NCOL], any: false, t_fade: 0, t_hit: 0, w: 0, h: 0, rng: 0, fed: false };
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

/// `get_px` of the rows a ..= b of column `i`, each at its own index of
/// `out` (rows a - 1 and b + 1 may be written too).
#[inline]
pub fn levels(i: usize, a: i16, b: i16, out: &mut [u8; ROWS]) {
    let (Some(m), true) = (cells(), i < su::NCOL && a <= b) else {
        out.fill(0);
        return;
    };
    let col = &m[i * PER..][..PER];
    let at = |c: usize| if c < NC { col[c / 2] >> (4 * (c & 1)) & 15 } else { 0 };
    // Cell c: rows 2 c + 1, 2 c + 2.
    let (mut c, end) = ((a.max(1) as usize - 1) / 2, (b.max(1) as usize + 1) / 2);
    let mut up = if c > 0 { at(c - 1) } else { 0 };
    let mut own = at(c);
    while c < end.min(NC + 1) {
        let dn = at(c + 1);
        let (x, y) = if own == 0 {
            (up, dn)
        } else {
            (3 * own + if up == 0 { own } else { up }, 3 * own + if dn == 0 { own } else { dn })
        };
        // (Past the last cell: nothing.)
        let k = (c < NC) as u8;
        out[2 * c + 1] = x * k;
        out[2 * c + 2] = y * k;
        up = own;
        own = dn;
        c += 1;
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
/// row x 16 for a frame `h` high (scope_ui::trace_fy without its rounding;
/// scope_page::dpo_screen has it inline).
#[cfg(test)]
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
    s.w = W * now.wrapping_sub(s.t_hit).min(DT) / DT;
    s.t_hit = now;
    let dt = now.wrapping_sub(s.t_fade);
    if dt < DT {
        return;
    }
    s.t_fade = now;
    if tau != 0 {
        decay(m, s, ((dt as u64 * STEP / tau as u64).min(15 << 16)) as u32);
    }
}

/// Every cell down by `k` / 65536 state steps on average (whole steps at
/// random: the fraction is the chance of one more).
#[inline(never)] // .cold (link-native.x): per frame / flush, never with a stream
fn decay(m: &mut [u8], s: &mut Dpo, k: u32) {
    for i in 0..su::NCOL {
        let col = &mut m[i * PER..][..PER];
        let mut j = 0;
        while j < PER {
            // Mostly dark: four bytes at once.
            // SAFETY: j + 4 <= PER.
            if j + 4 <= PER && unsafe { col.as_ptr().add(j).cast::<u32>().read_unaligned() } == 0 {
                j += 4;
                continue;
            }
            let b = col[j];
            if b == 0 {
                j += 1;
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
            col[j] = nb;
            j += 1;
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

/// The brush of one screen's columns: the cells, borrowed once.
pub struct Pen {
    m: &'static mut [u8],
    s: &'static mut Dpo,
    /// The first frame row (x 16) below the graph.
    bot: i32,
    /// A full row's weight.
    w: u32,
    main: bool,
}

/// For the shown frame's columns (`main`) or a further screen's of the record
/// (dark cells only, half the weight). None: no cells.
#[inline]
pub fn pen(main: bool) -> Option<Pen> {
    let (m, s) = (cells()?, d());
    let w = if main { s.w } else { s.w / 2 };
    Some(Pen { m, bot: 16 * (s.h as i32 - 1).min(2 * NC as i32 + 1), w, main, s })
}

/// `Pen::hit` of a single column (the host tools).
#[cfg(not(target_os = "none"))]
pub fn hit(i: usize, a16: i32, b16: i32, main: bool) {
    if let Some(mut p) = pen(main) {
        p.hit(i, a16, b16);
    }
}

impl Pen {
    /// A trace over column `i` from frame row `a16` to `b16` (x 16, a16 <= b16;
    /// the brush's top edges).
    #[inline(always)]
    pub fn hit(&mut self, i: usize, a16: i32, b16: i32) {
        let (m, s, main) = (&mut *self.m, &mut *self.s, self.main);
        // The brush [a16, b16 + 16) within frame rows 1 ..= h - 2 (and the cells).
        let (lo, hi) = (a16.max(16), (b16 + 16).min(self.bot));
        if i >= su::NCOL || a16 > b16 || lo >= hi {
            return;
        }
        let len = (b16 + 16 - a16).clamp(16, 96) as u32;
        // Cell c: frame rows 2c + 1, 2c + 2, i.e. [32 c + 16, 32 c + 48).
        let (mut c, end) = ((lo as u32 as usize - 16) / 32, ((hi as u32 as usize - 17) / 32 + 1).min(NC));
        let col = &mut m[i * PER..][..PER];
        let mut ch = false;
        while c < end {
            // A further screen only lights dark cells: eight lit ones at once.
            if !main && c & 1 == 0 && c + 8 <= end {
                // SAFETY: c / 2 + 4 <= end / 2 <= PER.
                let x = unsafe { col.as_ptr().add(c / 2).cast::<u32>().read_unaligned() };
                if (x | x >> 1 | x >> 2 | x >> 3) & 0x1111_1111 == 0x1111_1111 {
                    c += 8;
                    continue;
                }
            }
            let (b, sh) = (&mut col[c / 2], 4 * (c & 1));
            let st = *b >> sh & 15;
            if main || st == 0 {
                let ca = 32 * c as i32 + 16;
                let ov = (hi.min(ca + 32) - lo.max(ca)).max(0) as u32;
                if ov != 0 {
                    let ns = add(s, st, self.w * ov / len);
                    if ns != st {
                        *b = *b & !(15 << sh) | ns << sh;
                        mark(&mut s.dirty[i], c);
                        ch = true;
                    }
                }
            }
            c += 1;
        }
        s.any |= ch;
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
    let Some(mut p) = pen(true) else {
        return;
    };
    for (i, &(a, b)) in tr.iter().enumerate() {
        if a <= b {
            p.hit(i, 16 * a as i32, 16 * b as i32);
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

    // The plain versions `hit` and `decay` must match (state by state, with
    // the same random numbers).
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

    fn ref_hit(m: &mut [u8], s: &mut Dpo, i: usize, a16: i32, b16: i32, main: bool) {
        let bot = 16 * (s.h as i32 - 1).min(2 * NC as i32 + 1);
        let (lo, hi) = (a16.max(16), (b16 + 16).min(bot));
        if lo >= hi {
            return;
        }
        let len = (b16 + 16 - a16).clamp(16, 96) as u32;
        let w = if main { W } else { W / 2 };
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

    fn ref_decay(m: &mut [u8], s: &mut Dpo, k: u32) {
        for i in 0..su::NCOL {
            for c in 0..NC {
                let st = get(m, i, c);
                if st != 0 {
                    let ns = st.saturating_sub(((k + rnd(s)) >> 16).min(15) as u8);
                    if ns != st {
                        mark(&mut s.dirty[i], c);
                        s.any = true;
                        put(m, i, c, ns);
                    }
                }
            }
        }
    }

    #[test]
    fn levels_match_get_px() {
        let m = cells().unwrap();
        let mut x = 5u32;
        for b in m.iter_mut() {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = if x >> 30 == 0 { (x >> 16) as u8 } else { 0 };
        }
        for i in [0, 1, 200, su::NCOL - 1] {
            for (a, b) in [(1, 1), (1, 280), (2, 2), (2, 3), (57, 190), (279, 280), (280, 280), (100, 101)] {
                let mut o = [77u8; ROWS];
                levels(i, a, b, &mut o);
                for fy in a..=b {
                    assert_eq!(o[fy as usize], get_px(i, fy), "column {i} row {fy} of {a}..{b}");
                }
            }
        }
        m.fill(0);
    }

    #[test]
    fn fast_loops_match_plain() {
        let mk = || Dpo { cnt: core::ptr::null_mut(), gen: 0, dirty: [(0, 0); su::NCOL], any: false, t_fade: 0, t_hit: 0, w: W, h: 281, rng: 7, fed: false };
        let (mut rs, mut rm) = (mk(), std::vec![0u8; BYTES]);
        let m = cells().unwrap();
        let s = d();
        *s = mk();
        m.fill(0);
        let mut x = 1u32;
        let mut r = |n: u32| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) % n
        };
        for round in 0..60 {
            let h = [281i16, 281, 200, 90][round / 15];
            s.h = h;
            rs.h = h;
            for _ in 0..3000 {
                let (i, a, main) = (r(20) as usize * 19, r(4700) as i32 - 60, r(4) == 0);
                let b = a + [0, 5, 40, 700, 4600][r(5) as usize].min(4700);
                hit(i, a, b, main);
                ref_hit(&mut rm, &mut rs, i, a, b, main);
            }
            let k = [3000, 65536, 200_000, 40][r(4) as usize];
            decay(m, s, k);
            ref_decay(&mut rm, &mut rs, k);
            assert!(m == &rm[..], "round {round}: cells");
            assert!(s.rng == rs.rng && s.dirty == rs.dirty && s.any == rs.any, "round {round}: state");
            assert!(round < 5 || rm.iter().any(|&b| b != 0));
            if round % 3 == 0 {
                discard();
                rs.dirty = [(0, 0); su::NCOL];
                rs.any = false;
            }
        }
    }
}
