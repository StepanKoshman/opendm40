//! Scope measurements (scope_gen_ui_v2_6.h section 4): computed on the
//! samples of the visible window, refreshed at most every 300 ms.
//! Stock item IDs: 0 Freq 1 +Duty 2 -Duty 3 +Wid 4 -Wid 5 +Pul 6 -Pul
//! 9 Cycl 10 Vpp 11 Vrms 12 Vmax 13 Vmin 14 Vtop 15 Vbas 16 Vamp 18 Vcrm 19 Vavg
//! (7/8/17 are the cursor readouts). Invalid values: NaN.
//! opendm40 (owner 2026-12-18): 20 Phase, 21 Delay, 22 Ratio between CH1
//! and a second trace, CH2 (the DMM) or, with the CH2 flag, REF
//! (scope_ref.rs): `inter`, the app's `meas_inter`.

use crate::num::F32Ops;
use crate::scope::Scope;

/// Items (stock 0..20 and the inter-channel 20..23).
pub const N: usize = 23;

pub const ITEMS: [(u8, &str, Unit); N] = [
    (0, "Freq", Unit::Hz),
    (9, "Cycl", Unit::S),
    (10, "Vpp", Unit::V),
    (11, "Vrms", Unit::V),
    (12, "Vmax", Unit::V),
    (13, "Vmin", Unit::V),
    (14, "Vtop", Unit::V),
    (15, "Vbas", Unit::V),
    (16, "Vamp", Unit::V),
    (19, "Vavg", Unit::V),
    (18, "Vcrm", Unit::V),
    (1, "+Duty", Unit::Pct),
    (2, "-Duty", Unit::Pct),
    (3, "+Wid", Unit::S),
    (4, "-Wid", Unit::S),
    (5, "+Pul", Unit::N),
    (6, "-Pul", Unit::N),
    (7, "X2-1", Unit::S),
    (8, "Xf", Unit::Hz),
    (17, "Y2-1", Unit::V),
    (20, "Phase", Unit::Deg),
    (21, "Delay", Unit::Ds),
    (22, "Ratio", Unit::Db),
];

/// The first inter-channel item (20 Phase, 21 Delay, 22 Ratio): CH1 to
/// CH2, or with the CH2 flag to REF.
pub const INTER: u8 = 20;

/// The item is an inter-channel one.
pub const fn is_inter(sel: u8) -> bool {
    item(sel) >= INTER
}

/// Default selection (stock 0x0804c6ac): Freq, Vpp, Cycl, Vrms.
pub const DEFAULT_SEL: [u8; 4] = [0, 10, 9, 11];
/// Selected items at most: 5 (opendm40: the wide graph's bar has a 5th
/// cell; the normal bar shows the first 4).
pub const MAX_SEL: usize = 5;

/// A selected item measures the DMM channel (CH2): this flag on its stock
/// id (`App::meas_sel`; the settings word keeps it, 8 bits per item).
pub const CH2: u8 = 0x80;

/// The stock id of a selected item.
pub const fn item(sel: u8) -> u8 {
    sel & !CH2
}

/// The item measures CH2.
pub const fn is_ch2(sel: u8) -> bool {
    sel & CH2 != 0
}

/// A selection byte a saved setting may hold.
pub const fn valid(sel: u8) -> bool {
    (item(sel) as usize) < N
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    V,
    Hz,
    S,
    Pct,
    N,
    /// Degrees (Phase), signed seconds (Delay), dB (Ratio).
    Deg,
    Ds,
    Db,
}

/// Results indexed by item ID (0..N).
#[derive(Clone, Copy)]
pub struct Results {
    pub v: [f32; N],
}

impl Results {
    pub const NONE: Results = Results { v: [f32::NAN; N] };
}

/// One trace for `inter`: peak-to-peak (its unit) and the first rising
/// crossing of its middle (fractional index; armed below a quarter of the
/// span, so noise on a level does not count).
#[inline(never)]
pub fn edge(n: usize, f: &dyn Fn(usize) -> f32) -> (f32, Option<f32>) {
    if n < 4 {
        return (f32::NAN, None);
    }
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for i in 0..n {
        let v = f(i);
        lo = lo.fmin(v);
        hi = hi.fmax(v);
    }
    let (arm, mid) = (lo + 0.25 * (hi - lo), 0.5 * (lo + hi));
    if !(hi > lo) {
        return (hi - lo, None);
    }
    let mut armed = false;
    let mut prev = f(0);
    for i in 1..n {
        let v = f(i);
        if v < arm {
            armed = true;
        } else if armed && v >= mid && prev < mid {
            return (hi - lo, Some(i as f32 - 1.0 + (mid - prev) / (v - prev)));
        }
        prev = v;
    }
    (hi - lo, None)
}

/// Phase (degrees) and delay (s) of B to A (`out[0..2]`; the ratio,
/// out[2], is the caller's): their first rising crossings `ta` / `tb` (s
/// from the window's start), A's period `per` (s; NaN: the delay is not
/// folded into +-half a period, no phase).
#[inline(never)] // size
pub fn inter(ta: Option<f32>, tb: Option<f32>, per: f32, out: &mut [f32]) {
    let (Some(ta), Some(tb)) = (ta, tb) else {
        out[0] = f32::NAN;
        out[1] = f32::NAN;
        return;
    };
    let mut d = tb - ta;
    if per.is_finite() && per > 0.0 {
        d -= per * libm_round(d / per);
        out[0] = d / per * 360.0;
    } else {
        out[0] = f32::NAN;
    }
    out[1] = d;
}

fn libm_round(x: f32) -> f32 {
    if x >= 0.0 { (x + 0.5) as i32 as f32 } else { -((-x + 0.5) as i32 as f32) }
}

pub fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1FBD_1DF5);
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

use crate::pack10::Src;

/// `hires`: MF > Display > Hi-res on: the levels come from the means of
/// the samples one screen column covers (`compute_codes` `k`), as the trace.
pub fn compute<S: Src + ?Sized>(d: &S, fs: f32, sc: &Scope, hires: bool) -> Results {
    // Volts are linear in the code: precompute instead of calling the
    // calibrated map per sample (that made a 50k-sample frame take ~100 ms).
    let v_0 = sc.volts(0.0);
    let v_k = sc.volts(1.0) - v_0;
    // (400 = scope::COLS; the host tests have no scope module)
    let k = if hires { d.len() / 400 } else { 1 };
    compute_codes(d, fs, v_0, v_k, k)
}

/// Sum of (v_0 + v_k c)^2 over `n` samples with code sum `s1` and code
/// square sum `s2`, in f64 (exact integer moments; the f64 expansion keeps
/// the cancellation of a large offset harmless).
fn sum_sq(n: u32, s1: u64, s2: u64, v_0: f32, v_k: f32) -> f64 {
    let (a, k) = (v_0 as f64, v_k as f64);
    n as f64 * a * a + 2.0 * a * k * s1 as f64 + k * k * s2 as f64
}

/// `compute` on codes with volts = v_0 + v_k * code. Per sample only integer
/// work (device check 2026-10-21: 11.4 ms per frame on the device with f32
/// sums and float compares): a histogram (min / max / top / base and the
/// mean / RMS moments come from it), then the edge state machine on integer
/// thresholds, then whole-cycle duty and the integer moments of Vcrm. The
/// sums are exact (integer moments, combined in f64), so the values match
/// the old f32 running sums to their rounding.
///
/// Hi-res (`k` >= 2, owner 2026-11-20): the histogram holds the means of
/// consecutive blocks of `k` samples, so Vmax / Vmin
/// / Vpp / Vtop / Vbas / Vamp / Vrms are those of the averaged signal (the
/// noise out, as a hi-res scope's) and the edge levels follow from them; the
/// edges, Freq and the duty still look at every sample (their timing), and
/// a clipped sample still voids Vpp / Vamp. `k` 0 / 1: every sample.
pub fn compute_codes<S: Src + ?Sized>(d: &S, fs: f32, v_0: f32, v_k: f32, k: usize) -> Results {
    let mut r = Results::NONE;
    let n = d.len();
    if n < 4 {
        return r;
    }
    let volts = |c: f32| v_0 + v_k * c;
    #[cfg(all(target_os = "none", feature = "dbg-prof"))]
    let tm0 = crate::prof::cyc();
    let mut hist = [0u16; 1024];
    let (mut rlo, mut rhi) = (1023u16, 0u16);
    // The view in chunks (Src::read: a packed one 4 codes a step).
    let mut buf = [0u16; crate::pack10::CHUNK];
    // A long record zoomed out: every 2nd (4th) sample, so that no count
    // passes 65 535 (a quiet input is all one code); the extremes still
    // see every sample.
    let st = if k >= 2 { 1 } else { 1 << ((n > 65_535) as usize + (n > 131_070) as usize) };
    if k >= 2 {
        // Whole blocks of k only (n / k of them).
        let (mut s, mut kn) = (0u32, 0usize);
        let mut i = 0;
        while i < n / k * k {
            let m = d.read(i, &mut buf[..(n / k * k - i).min(crate::pack10::CHUNK)]);
            for &c in &buf[..m] {
                let c = c.min(1023);
                rlo = rlo.min(c);
                rhi = rhi.max(c);
                s += c as u32;
                kn += 1;
                if kn == k {
                    let c = ((s + k as u32 / 2) / k as u32) as usize;
                    hist[c] = hist[c].saturating_add(1);
                    (s, kn) = (0, 0);
                }
            }
            i += m.max(1);
        }
    } else {
        let mut i = 0;
        while i < n {
            let m = d.read(i, &mut buf);
            let mut j = 0;
            while j < m {
                let c = buf[j % crate::pack10::CHUNK].min(1023) as usize;
                hist[c] = hist[c].saturating_add(1);
                j += st;
            }
            if st > 1 {
                for &c in &buf[..m] {
                    rlo = rlo.min(c.min(1023));
                    rhi = rhi.max(c.min(1023));
                }
            }
            i += m.max(1);
        }
    }
    #[cfg(all(target_os = "none", feature = "dbg-prof"))]
    let tm1 = crate::prof::cyc();
    #[cfg(all(target_os = "none", feature = "dbg-prof"))]
    crate::prof::add(crate::prof::MHIST, tm1.wrapping_sub(tm0));
    let (mut lo, mut hi) = (1023u16, 0u16);
    let (mut s1, mut s2) = (0u64, 0u64);
    for (c, &h) in hist.iter().enumerate() {
        if h != 0 {
            lo = lo.min(c as u16);
            hi = c as u16;
            s1 += h as u64 * c as u64;
            s2 += h as u64 * (c * c) as u64;
        }
    }
    if st > 1 {
        (lo, hi) = (rlo, rhi);
    }
    let (vmax, vmin) = (volts(hi as f32), volts(lo as f32));
    r.v[12] = vmax;
    r.v[13] = vmin;
    // The moments over what the histogram holds (Hi-res: whole blocks, one
    // count each;
    // the count must match s1 / s2, a large offset v_0 cancels in them).
    let nh = if k >= 2 { n / k } else { n.div_ceil(st) };
    r.v[19] = ((v_0 as f64 * nh as f64 + v_k as f64 * s1 as f64) / nh as f64) as f32;
    r.v[11] = sqrt((sum_sq(nh as u32, s1, s2, v_0, v_k) / nh as f64) as f32);
    let (rlo, rhi) = if k >= 2 { (rlo, rhi) } else { (lo, hi) };
    let clipped = rlo == 0 || rhi >= 1023;
    r.v[10] = if clipped { f32::NAN } else { vmax - vmin };
    // Top / base: most populated bin in the upper / lower 30 % band, when
    // it is a plateau: the band's best three-bin window holds at least 4x
    // the band's mean for three bins (a wide band), or at least half of the
    // band's samples (a narrow band: a small square, where 4x the mean is
    // more than the whole band). Else (a triangle or ramp fills the band
    // evenly, so its "mode" is any bin of the band) the extreme, Vmax /
    // Vmin (#129).
    let pp_c = (hi - lo) as f32;
    let top_from = (hi as f32 - 0.3 * pp_c) as usize;
    let base_to = (lo as f32 + 0.3 * pp_c) as usize;
    let mode_in = |a: usize, b: usize, ext: usize| -> usize {
        let b = b.min(1023);
        let (mut best, mut sum, mut win) = (a, 0usize, 0usize);
        for i in a..=b {
            sum += hist[i] as usize;
            if hist[i] > hist[best] {
                best = i;
            }
            let w: usize = hist[i.saturating_sub(1).max(a)..=(i + 1).min(b)].iter().map(|&h| h as usize).sum();
            win = win.max(w);
        }
        if win * (b + 1 - a) >= 12 * sum || 2 * win >= sum { best } else { ext }
    };
    let tb = mode_in(top_from, hi as usize, hi as usize);
    let bb = mode_in(lo as usize, base_to, lo as usize);
    let (vtop, vbas) = (volts(tb as f32), volts(bb as f32));
    r.v[14] = vtop;
    r.v[15] = vbas;
    r.v[16] = if bb == 0 || tb == 1023 || clipped && k >= 2 { f32::NAN } else { vtop - vbas };
    // Edge analysis on codes: 10 / 50 / 90 % of base..top.
    if tb > bb + 4 {
        let span = (tb - bb) as f32;
        let l10 = bb as f32 + 0.1 * span;
        let l50 = bb as f32 + 0.5 * span;
        let l90 = bb as f32 + 0.9 * span;
        // The same tests on integer codes (all three levels are > 0):
        // c >= l <=> c >= ceil(l); c <= l <=> c <= floor(l).
        let ceil = |l: f32| -> u16 {
            let f = l as u16;
            if (f as f32) < l { f + 1 } else { f }
        };
        let (h50, h90, f10) = (ceil(l50), ceil(l90), l10 as u16);
        // State: 1 = high (passed 90 %), 0 = low (passed 10 %), 2 = not
        // known yet. Plain integers and one pass over each chunk (an
        // Option state and per-code refill tests were ~6.5 ms a 25 000-code
        // screen on the device).
        let mut state = 2u8;
        let mut rises = [0usize; 2]; // first, last rising 50 % crossing
        let mut nrise = 0u32;
        // ... and falling: a frame of two periods triggered on a rising
        // edge has one whole rise inside (the other two sit on its ends)
        // but two falls (the DMM wave view at 5 ms/div with 40 Hz showed
        // "Freq: --").
        let mut falls = [0usize; 2];
        let mut nfall = 0u32;
        let (mut hp, mut lp) = (0u32, 0u32);
        let mut prev_hi = d.at(0) >= h50;
        // The last 50 % crossing (usize::MAX: none yet).
        let mut cross50 = usize::MAX;
        let mut i0 = 0;
        while i0 < n {
            let m = d.read(i0, &mut buf);
            for (t, &c) in buf[..m].iter().enumerate() {
                let i = i0 + t;
                let now_hi = c >= h50;
                if now_hi != prev_hi {
                    cross50 = i;
                    prev_hi = now_hi;
                }
                if state == 0 {
                    if c >= h90 {
                        state = 1;
                        let at = if cross50 == usize::MAX { i } else { cross50 };
                        if nrise == 0 {
                            rises[0] = at;
                        }
                        rises[1] = at;
                        nrise += 1;
                        lp += 1;
                    }
                } else if state == 1 {
                    if c <= f10 {
                        state = 0;
                        let at = if cross50 == usize::MAX { i } else { cross50 };
                        if nfall == 0 {
                            falls[0] = at;
                        }
                        falls[1] = at;
                        nfall += 1;
                        hp += 1;
                    }
                } else if c >= h90 {
                    state = 1;
                } else if c <= f10 {
                    state = 0;
                }
            }
            i0 += m.max(1);
        }
        #[cfg(all(target_os = "none", feature = "dbg-prof"))]
        let tm2 = crate::prof::cyc();
        #[cfg(all(target_os = "none", feature = "dbg-prof"))]
        crate::prof::add(crate::prof::MEDGE, tm2.wrapping_sub(tm1));
        // Whole cycles between the first and the last rise, else fall.
        let edges = if nrise >= 2 && rises[1] > rises[0] {
            Some((nrise, rises))
        } else if nfall >= 2 && falls[1] > falls[0] {
            Some((nfall, falls))
        } else {
            None
        };
        if let Some((ne, e)) = edges {
            let cycles = (ne - 1) as f32;
            let samples = (e[1] - e[0]) as f32;
            let f = fs * cycles / samples;
            r.v[0] = f;
            r.v[9] = 1.0 / f;
            // Duty / widths over whole cycles.
            let mut hn = 0u32;
            let (mut c1, mut c2) = (0u64, 0u64);
            let mut i = e[0];
            while i < e[1] {
                let m = d.read(i, &mut buf[..(e[1] - i).min(crate::pack10::CHUNK)]);
                for &c in &buf[..m] {
                    hn += (c >= h50) as u32;
                    c1 += c as u64;
                    c2 += (c as u32 * c as u32) as u64;
                }
                i += m.max(1);
            }
            let cnt = (e[1] - e[0]) as u32;
            let ln = cnt - hn;
            let tot = (hn + ln).max(1) as f32;
            r.v[1] = hn as f32 * 100.0 / tot;
            r.v[2] = 100.0 - r.v[1];
            r.v[3] = hn as f32 / cycles / fs;
            r.v[4] = ln as f32 / cycles / fs;
            r.v[18] = sqrt((sum_sq(cnt, c1, c2, v_0, v_k) / cnt.max(1) as f64) as f32);
        }
        #[cfg(all(target_os = "none", feature = "dbg-prof"))]
        crate::prof::add(crate::prof::MDUTY, crate::prof::cyc().wrapping_sub(tm2));
        r.v[5] = hp as f32;
        r.v[6] = lp as f32;
    }
    r
}

/// "label value unit" in the stock style (<= 15 chars).
#[allow(dead_code)] // tools (ui-render); the app uses format_unit
pub fn format<'a>(buf: &'a mut [u8; 24], id: u8, v: f32) -> &'a str {
    format_unit(buf, id, v, false)
}

/// `format`; `amps`: the vertical items are currents (the DMM wave view's
/// A rows): "Irms: 12.3mA" instead of "Vrms: 12.3mV".
pub fn format_unit<'a>(buf: &'a mut [u8; 24], id: u8, v: f32, amps: bool) -> &'a str {
    let (name, unit) = ITEMS.iter().find(|i| i.0 == id).map(|i| (i.1, i.2)).unwrap_or(("?", Unit::V));
    let amps = amps && unit == Unit::V;
    let mut n = 0;
    let mut put = |b: &mut [u8; 24], s: &[u8]| {
        let k = s.len().min(24 - n);
        b[n..n + k].copy_from_slice(&s[..k]);
        n += k;
    };
    if amps && name.starts_with('V') {
        put(buf, b"I");
        put(buf, &name.as_bytes()[1..]);
    } else {
        put(buf, name.as_bytes());
    }
    put(buf, b":");
    if !v.is_finite() || (v < 0.0 && !matches!(unit, Unit::V | Unit::Deg | Unit::Ds | Unit::Db)) {
        put(buf, b" --");
        return core::str::from_utf8(&buf[..n]).unwrap_or("");
    }
    // Scale on a value nudged up by 1e-6 so 0.999999e-3 s shows as 1.00 ms.
    let v = v * 1.000_001;
    let (scaled, pre): (f32, &str) = match unit {
        Unit::V => {
            let a = v.abs();
            if a >= 1e3 {
                (v / 1e3, "kV")
            } else if a >= 1.0 || a == 0.0 {
                (v, "V")
            } else if a >= 1e-3 {
                (v * 1e3, "mV")
            } else {
                (v * 1e6, "uV")
            }
        }
        Unit::Hz => {
            if v >= 1e6 {
                (v / 1e6, "MHz")
            } else if v >= 1e3 {
                (v / 1e3, "kHz")
            } else if v >= 1.0 {
                (v, "Hz")
            } else {
                (v * 1e3, "mHz")
            }
        }
        Unit::S | Unit::Ds => {
            let s = if v < 0.0 { -1.0 } else { 1.0 };
            let v = v.abs();
            let (x, p) = if v >= 1.0 {
                (v, "s")
            } else if v >= 1e-3 {
                (v * 1e3, "ms")
            } else if v >= 1e-6 {
                (v * 1e6, "us")
            } else {
                (v * 1e9, "ns")
            };
            (s * x, p)
        }
        Unit::Deg => (v, "deg"),
        Unit::Db => (v, "dB"),
        #[allow(unreachable_patterns)]
        Unit::S => {
            if v >= 1.0 {
                (v, "s")
            } else if v >= 1e-3 {
                (v * 1e3, "ms")
            } else if v >= 1e-6 {
                (v * 1e6, "us")
            } else {
                (v * 1e9, "ns")
            }
        }
        Unit::Pct => (v, "%"),
        Unit::N => (v, ""),
    };
    let a = scaled.abs();
    let dec = if unit == Unit::N {
        0
    } else if a < 9.995 {
        2
    } else if a < 99.95 {
        1
    } else {
        0
    };
    let mut t = [0u8; 16];
    let s = crate::dmm::format(&mut t, scaled, dec);
    put(buf, s.as_bytes());
    if amps {
        // The prefix only, then the unit (pre = "kV" / "V" / "mV" / "uV").
        put(buf, &pre.as_bytes()[..pre.len() - 1]);
        put(buf, b"A");
    } else {
        put(buf, pre.as_bytes());
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}
