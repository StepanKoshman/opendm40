//! Digital phosphor (Display > Persist DPO / HOT, feature `dpo`): CH1's
//! trace as a hit count per graph cell (1 column x CELL frame rows), drawn
//! by `scope_ui::Graph::flush` in a brightness (DPO) or heat (HOT) ramp.
//!
//! Counts are 8-bit (0.4.25, owner 2026-11-20): the shown frame's hit adds
//! HIT (to 255), a further triggered screen of the record (`hit` with
//! `main` false, scope_page.rs sp_dpo_more) lights a dark cell with HIT / 2
//! only, so a rare event shows at once and the shares stay those of the
//! shown frames. The counts decay in time, not per frame: every frame each
//! cell loses c x dt / tau, the fraction dithered over the frames (no
//! minimum step), tau from Display > Decay (`DECAY_MS`; INF: none). A
//! cell hit in a share p of the frames settles near HIT x p x
//! frames-per-tau. The colour is a level 1..15 of the count on a log scale
//! (`LEVEL`: 1 .. 200 in 14 equal ratios, 200 and above the top level, so
//! the saturated core does not flicker with its decay), as a real DPO's
//! intensity.
//!
//! The trace's shape is per row (owner 2026-11-28: a thin trace was drawn
//! 4 rows thick, in steps): a cell is CELL = 8 rows, and each row has a
//! "lit" bit, set when a trace passes over it and cleared as the cell's
//! count decays (`decay`: the same dithered share of the lit rows each
//! frame, all of them when the count reaches 0). A pixel shows only on a
//! lit row, at the level of the count between the two nearest cells'
//! centres (`get_px`), so the brightness grades smoothly and the shape is
//! the trace's own. (2-row cells with a 4-bit level each were tried first:
//! the levels' random rounding showed as a ripple; 4-row cells with the
//! blend alone still drew a thin trace as 4-row steps.) A cell whose
//! pixels may change repaints its rows and half a cell beyond them
//! (`take`).
//!
//! Memory: NCOL x NB count bytes, NCOL x NB row-bit bytes (one byte = a
//! cell's 8 rows; 27 230 B together) and the count -> level table (`LVL`,
//! 256 B, built at each claim) in the tail of the scope's record buffer,
//! lent only while the phosphor is shown (scope::dpo_tail: the rings are
//! 14 K samples shorter then; roll and Persist other than DPO / HOT keep the
//! whole record). `attach` takes it each render.

use crate::lcd::Color;
use crate::scope_ui as su;

pub const ENABLED: bool = cfg!(feature = "dpo") || cfg!(not(target_os = "none"));
/// Frame rows per cell and cells per column (the full page frame's rows
/// 1..280; the combined view uses the first ones).
pub const CELL: i16 = 8;
pub const NB: usize = 35;
const BYTES: usize = if ENABLED { su::NCOL * NB } else { 0 };
/// The rows' lit bits after the counts: byte i * NB + c = cell c's rows,
/// bit k = row 8 c + k (frame row 8 c + k + 1).
const ROWB: usize = BYTES;
/// Count -> level table after the row bits (256 B of the loan's slack,
/// built at each claim): one load instead of up to 15 compares a cell.
const LVL: usize = 2 * BYTES;
const TOTAL: usize = if ENABLED { 2 * BYTES + 256 } else { 0 };
/// A shown frame's hit.
const HIT: u8 = 16;
/// Count -> level: the level is the number of these a count reaches
/// (round(200^(k/14)), k = 0..14).
const LEVEL: [u8; 15] = [1, 2, 3, 4, 5, 7, 10, 14, 21, 30, 44, 64, 93, 136, 200];
/// Display > Decay: the counts' time constant (ms; 0 = INF, no decay) and
/// its names; index 3 (1 s) is the default (0.1 s: owner 2026-11-22, 0.2 s:
/// 2026-11-28).
pub const DECAY_MS: [u32; 7] = [100, 200, 300, 1000, 3000, 10_000, 0];
pub const DECAY_NAMES: [&str; 7] = ["0.1s", "0.2s", "0.3s", "1s", "3s", "10s", "INF"];
/// The default's index (1 s).
pub const DECAY_DEF: u8 = 3;

fn level_of(c: u8) -> u8 {
    // (a plain loop: the iterator chain stays calls at opt-level "z")
    let mut n = 0;
    while n < 15 && c >= LEVEL[n] {
        n += 1;
    }
    n as u8
}

/// Count -> level (the table; the memory is lent: callers checked `cnt`).
#[cfg(target_os = "none")]
#[inline(always)]
fn level(c: u8) -> u8 {
    // SAFETY: LVL + 255 < TOTAL, inside the loan.
    unsafe { *cntp().add(LVL + c as usize) }
}
/// The host tools: no claim (`attach`), so no table.
#[cfg(not(target_os = "none"))]
fn level(c: u8) -> u8 {
    level_of(c)
}

/// A cell's (or a row's) own dither start: a hash (top bits used), so the
/// decay steps fall on different frames with no column or row pattern.
#[inline(always)]
fn hash(i: usize, j: usize) -> u32 {
    (i as u32).wrapping_mul(0x9E37_79B1) ^ (j as u32).wrapping_mul(0x85EB_CA77)
}

pub struct Dpo {
    /// The counts (BYTES at scope::dpo_tail; null: not lent) and the claim
    /// they were zeroed for.
    cnt: *mut u8,
    gen: u32,
    /// Per column: cells to repaint (first, last + 1; last + 1 == 0: none,
    /// so the all-zero .sram_bss start is "nothing").
    dirty: [(u8, u8); su::NCOL],
    any: bool,
    frames: u8,
    /// The time (ms) of the last decay ([0]; the rest unused).
    t_fade: [u32; 4],
    /// Frame height the counts were taken at (another view: start over).
    h: i16,
}

#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut D: Dpo = Dpo { cnt: core::ptr::null_mut(), gen: 0, dirty: [(0, 0); su::NCOL], any: false, frames: 0, t_fade: [0; 4], h: 0 };
/// The host tools' counts (no scope buffer there).
#[cfg(not(target_os = "none"))]
static mut HOST: [u8; TOTAL] = [0; TOTAL];
#[cfg(target_os = "none")]
const _: () = assert!(TOTAL <= crate::scope::DPO_K * 2);

fn d() -> &'static mut Dpo {
    // SAFETY: main loop only (the scope page and its graph flush).
    unsafe { &mut *core::ptr::addr_of_mut!(D) }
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

/// The counts' memory (null: none).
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

/// The counts and the rows' lit bits (each NCOL x NB), while lent.
fn cnt() -> Option<(&'static mut [u8], &'static mut [u8])> {
    let p = cntp();
    // SAFETY: 2 x BYTES at scope::dpo_tail while lent (main loop only),
    // two disjoint halves.
    (!p.is_null() && ENABLED).then(|| unsafe { (core::slice::from_raw_parts_mut(p, BYTES), core::slice::from_raw_parts_mut(p.add(ROWB), BYTES)) })
}

/// The scope's loan (scope::dpo_tail, each render): none: no counts; a
/// new claim: the counts start at zero.
pub fn attach(mem: Option<(*mut u8, u32)>) {
    let s = d();
    match mem {
        None => s.cnt = core::ptr::null_mut(),
        Some((p, g)) => {
            if s.cnt != p || s.gen != g {
                s.cnt = p;
                s.gen = g;
                // SAFETY: as `cnt`.
                unsafe { core::ptr::write_bytes(p, 0, 2 * BYTES) };
                for c in 0..256 {
                    // SAFETY: as `cnt` (TOTAL lent).
                    unsafe { *p.add(LVL + c) = level_of(c as u8) };
                }
                s.dirty = [(0, 0); su::NCOL];
                s.any = false;
                s.frames = 0;
            }
        }
    }
}

/// Colour level (0..15) of frame row `fy` in column `i` (0: none): 0 on a
/// row not lit, else the count between the two nearest cells' centres (row
/// 4.5 + CELL c), interpolated linearly (`blend`), then its level (`LEVEL`), so a
/// saturated core keeps the top level and the brightness grades over a
/// cell instead of a step.
#[inline]
pub fn get_px(i: usize, fy: i16) -> u8 {
    let p = cntp();
    let r = fy as i32 - 1;
    if !ENABLED || p.is_null() || i >= su::NCOL || !(0..NB as i32 * 8).contains(&r) {
        return 0;
    }
    // SAFETY: i * NB + r / 8 < BYTES (i < NCOL, r < 8 NB).
    if unsafe { *p.add(ROWB + i * NB + r as usize / 8) } >> (r & 7) & 1 == 0 {
        return 0;
    }
    // In half rows from the first centre: cells are 16 apart, a row's
    // position is odd (weights 1, 3, .. 15 of 16).
    let pos = 2 * r - 7;
    let c0 = pos.div_euclid(16);
    let w = pos.rem_euclid(16) as u32;
    let at = |c: i32| -> u32 {
        let c = c.clamp(0, NB as i32 - 1) as usize;
        // SAFETY: i * NB + c < BYTES (i < NCOL, c < NB).
        unsafe { *p.add(i * NB + c) as u32 }
    };
    level(blend(at(c0), at(c0 + 1), w))
}

/// The count `w` / 16 of the way from `a` to `b`; a cell with no count
/// (its rows all dark) takes the other's, so a thin trace near a cell's
/// edge is not drawn dimmer than at its centre.
#[inline(always)]
fn blend(a: u32, b: u32, w: u32) -> u8 {
    let (a, b) = (if a == 0 { b } else { a }, if b == 0 { a } else { b });
    ((a * (16 - w) + b * w + 8) / 16) as u8
}

/// Cell `c` of column `i` went from count `n` to `m` (stored): does a pixel
/// row blended with it (`get_px`: its 8 rows' halves and its neighbours')
/// change level? Only then it is repainted (owner 2026-11-21: repainting
/// every changed count made DPO / HOT visibly slower). Each check is
/// against the counts as they are now, so a chain of changes that each
/// shows nothing leaves the drawn pixels right.
// Region A2 (zero-wait, the slack below the loader marker): region B
// was short with it there.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.a2.dpo_shows")]
fn shows(cnt: &[u8], i: usize, c: usize, n: u8, m: u8) -> bool {
    debug_assert!(i < su::NCOL && c < NB && cnt.len() >= su::NCOL * NB);
    // (at the ends `get_px` clamps: the cell is its own neighbour)
    // SAFETY: i < NCOL, c < NB (the callers' loops), the neighbours checked.
    let (p0, p1) = if c > 0 { let v = unsafe { *cnt.get_unchecked(i * NB + c - 1) }; (v, v) } else { (n, m) };
    let (q0, q1) = if c + 1 < NB { let v = unsafe { *cnt.get_unchecked(i * NB + c + 1) }; (v, v) } else { (n, m) };
    let bl = |a: u8, b: u8, w: u32| level(blend(a as u32, b as u32, w));
    let mut w = 1;
    while w < 16 {
        if bl(p0, n, w) != bl(p1, m, w) || bl(n, q0, w) != bl(m, q1, w) {
            return true;
        }
        w += 2;
    }
    false
}

/// Forget every count (settings changed, mode off); the columns that had
/// any are repainted.
#[inline(never)] // .cold (link-native.x): a settings change only
pub fn clear() {
    if !ENABLED {
        return;
    }
    let Some((cnt, rows)) = cnt() else {
        return;
    };
    let s = d();
    for i in 0..su::NCOL {
        let (mut lo, mut hi) = (u8::MAX, 0u8);
        for j in 0..NB {
            let k = i * NB + j;
            if cnt[k] | rows[k] != 0 {
                lo = lo.min(j as u8);
                hi = j as u8;
                cnt[k] = 0;
                rows[k] = 0;
            }
        }
        if lo <= hi {
            mark(&mut s.dirty[i], lo as usize);
            mark(&mut s.dirty[i], hi as usize);
            s.any = true;
        }
    }
    s.frames = 0;
}

/// A trace over column `i`, frame rows `a..=b` of a frame `h` high: the
/// shown frame's (`main`) adds HIT to its cells, a further screen of the
/// record only lights the dark ones (HIT / 2).
pub fn hit(i: usize, a: i16, b: i16, h: i16, main: bool) {
    let (a, b) = (a.max(1), b.min(h - 2).min(NB as i16 * CELL));
    let Some((cnt, rows)) = cnt() else {
        return;
    };
    if a > b || i >= su::NCOL {
        return;
    }
    let s = d();
    // Rows a - 1 ..= b - 1 (0-based) lit; the cells' counts.
    let (r0, r1) = ((a - 1) as usize, (b - 1) as usize);
    for c in r0 / 8..=r1 / 8 {
        let k = i * NB + c;
        let lo = r0.max(8 * c) - 8 * c;
        let hi = r1.min(8 * c + 7) - 8 * c;
        let lit = rows[k] | ((2u32 << hi) - (1u32 << lo)) as u8;
        let n = cnt[k];
        let m = if main { n.saturating_add(HIT) } else if n == 0 { HIT / 2 } else { n };
        let mut show = lit != rows[k];
        rows[k] = lit;
        if m != n {
            cnt[k] = m;
            show |= shows(cnt, i, c, n, m);
        }
        if show {
            mark(&mut s.dirty[i], c);
            s.any = true;
        }
    }
}

/// One fresh frame: `tr` = CH1's frame rows per column (EMPTY: none),
/// frame height `h`, the time `now` (ms) and the decay `tau` (ms, 0: INF);
/// then every cell decays by the time since the last frame.
pub fn frame(tr: &[(i16, i16); su::NCOL], h: i16, now: u32, tau: u32) {
    let Some((cnt, rows)) = cnt() else {
        return;
    };
    NCH.store(0, core::sync::atomic::Ordering::Relaxed);
    if d().h != h {
        clear();
        d().h = h;
    }
    let s = d();
    s.frames = s.frames.wrapping_add(1);
    let f = s.frames as u32;
    let dt = now.wrapping_sub(s.t_fade[0]);
    s.t_fade[0] = now;
    // The old counts decay first, then this frame's trace adds to them
    // (owner 2026-11-28: with 0.1 s and a frame every second or more, the
    // decay after the hits cleared the new trace too, an empty screen as
    // if nothing triggered).
    if tau != 0 {
        decay(cnt, rows, s, f, dt, tau);
    }
    for (i, &(a, b)) in tr.iter().enumerate() {
        hit(i, a, b, h, true);
    }
    #[cfg(all(target_os = "none", feature = "dbg-prof"))]
    crate::prof::add(crate::prof::NCELL, NCH.load(core::sync::atomic::Ordering::Relaxed).saturating_mul(200));
}

/// `frame`'s decay of every count by the time `dt` (ms) since the last
/// frame, time constant `tau` (ms), frame number `f` (the dither).
fn decay(cnt: &mut [u8], rows: &mut [u8], s: &mut Dpo, f: u32, dt: u32, tau: u32) {
    // c -= c x k / 65536 (k = 65536 x dt / tau, at most 65536: a frame is
    // ~25 ms, so k / 256 would lose most of 10 s's decay to rounding).
    let k = ((dt as u64 * 65536 / tau as u64).min(65536)) as u32;
    // Every cell every frame, by c x k / 256 with the fraction dithered
    // (owner 2026-11-21: a group of the cells decaying every 4th frame
    // showed as stripes when the groups were columns, as scattered dots
    // when they were a scatter): `dith` runs through 0..255 over 256
    // frames for each cell, from its own start (`group`'s hash), so the
    // decay is c x k / 256 on average with no minimum of 1 and no cycle.
    // A lit row goes dark with the same share (k / 65536 a frame, dithered
    // per row over 256 frames in steps of 256, so a long decay's small k
    // still clears rows): the trace's old places fade out of the shape as
    // its count falls, the rows hit again are lit again by this frame's `hit`.
    let fr = f.wrapping_mul(157) << 8;
    // (a row's start: the cell's hash plus 1/8 turn a row, so a cell's
    // rows go dark spread over the frames)
    for i in 0..su::NCOL {
        for j in 0..NB {
            let x = i * NB + j;
            let n = cnt[x];
            if n == 0 && rows[x] == 0 {
                continue;
            }
            let dith = (hash(i, j) >> 24).wrapping_add(f.wrapping_mul(157)) & 255;
            let dn = ((n as u32 * k + (dith << 8)) >> 16).min(n as u32) as u8;
            let mut lit = rows[x];
            if n == dn {
                lit = 0;
            } else {
                let mut r = (hash(i, j) >> 8).wrapping_add(fr);
                for b in 0..8 {
                    if r & 0xFFFF < k {
                        lit &= !(1 << b);
                    }
                    r = r.wrapping_add(0x2000);
                }
            }
            let mut show = lit != rows[x];
            rows[x] = lit;
            if dn != 0 {
                cnt[x] = n - dn;
                show |= shows(cnt, i, j, n, n - dn);
            }
            if show {
                mark(&mut s.dirty[i], j);
                s.any = true;
            }
        }
    }
}

/// Any column to repaint.
#[inline]
pub fn any() -> bool {
    ENABLED && d().any
}

/// The frame rows of column `i` to repaint (taken: reset).
#[inline]
pub fn take(i: usize) -> Option<(i16, i16)> {
    if !ENABLED {
        return None;
    }
    let dt = &mut d().dirty[i];
    if dt.1 == 0 {
        return None;
    }
    // The cells' rows and half a cell beyond (`get_px` blends them in).
    let r = (1 + dt.0 as i16 * CELL - CELL / 2, dt.1 as i16 * CELL + CELL / 2);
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

/// Level -> colour: `heat` false: the trace colour over the graph fill in
/// 15 steps (level 15 at full colour); true: the heat ramp (blue .. white),
/// two levels a colour.
pub fn colours(trace: Color, heat: bool) -> [Color; 16] {
    let mut t = [su::C_FILL; 16];
    // Blue, azure, cyan, green, yellow, orange, pale yellow, white (owner
    // 2026-11-20: less red, white on top).
    const HEAT: [Color; 8] = [0x001f, 0x02bf, 0x07ff, 0x07e0, 0xffe0, 0xfd20, 0xfff0, 0xffff];
    for c in 1..16usize {
        t[c] = if heat {
            HEAT[(c - 1) / 2]
        } else {
            let a = 48 + (c as u32 - 1) * (255 - 48) / 14;
            su::blend565(trace, su::C_FILL, a as u8)
        };
    }
    t
}
