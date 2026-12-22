//! Unit tests of dmm.rs (run by tools/meter-test).

use super::*;

/// Temperature correction (owner 2026-11-28): the slots by mode / range
/// (scpi-test: by full scale), the record words, and reading x (1 - ppm 1e-6 (T - T0)).
#[test]
fn tcor_slots_words_apply() {
    assert_eq!((tc_idx(3, 1), tc_idx(1, 0), tc_idx(1, 3), tc_idx(10, 0), tc_idx(10, OHM600), tc_idx(10, OHMNS), tc_idx(0, 0)), (Some(1), Some(2), Some(5), Some(6), Some(13), None, None));
    let mut c = [0i16; TC_N];
    c[2] = -450;
    c[9] = 123;
    let w = tc_pack(&c, -150, true, false);
    assert_eq!(tc_unpack(&w), (c, -150, true, false));
    assert_eq!(tc_pack(&[0; TC_N], 0, false, true), [0; 10]);
    assert_eq!(tc_unpack(&[0; 10]).3, true);
    // The shunt's slots in words 8 / 9, word 7 kept (a v13 record's 8
    // words, zero-extended, load as before).
    c[TC_SH] = 187;
    c[TC_SH + 3] = 3770;
    let w = tc_pack(&c, -150, true, false);
    assert_eq!((w[8], w[9] >> 16), (187, 3770));
    assert_eq!(tc_unpack(&w), (c, -150, true, false));
    // 6 V range, T = T0 + 10: -45 ppm / C -> x (1 + 450e-6).
    assert!((tc_factor(-450, 33.5, 23.5) - 1.00045).abs() < 2e-6);
    assert!((tc_factor(123, 15.0, 25.0) - (1.0 + 123e-6)).abs() < 2e-6);
}

/// The shunt model (owner 2026-11-29, device fit): 10 A for 60 s from
/// cold, the slow state far from steady, the fast one near it; the
/// reading 0.27 % low -> the correction lifts it.
#[test]
fn shunt_model() {
    let k = [18.7, 27.0, 1040.4, 377.0];
    let mut x = [0.0f32; 2];
    for _ in 0..120 {
        x[0] = sh_step(x[0], 100.0, 0.5, k[1]);
        x[1] = sh_step(x[1], 1e5 * SH_SLOW, 0.5, k[3]);
    }
    assert!(x[0] > 85.0 && x[0] < 92.0, "{}", x[0]);
    assert!(x[1] > 0.55 && x[1] < 0.66, "{}", x[1]);
    let p = sh_ppm(&k, &x);
    assert!(p < -2200.0 && p > -2500.0, "{p}");
    // A long gap: e^-q within a few % (q = 3: 0.0498).
    assert!((sh_step(1.0, 0.0, 81.0, 27.0) - 0.118).abs() < 0.01);
    assert_eq!(sh_step(0.0, 0.0, 0.5, 0.0), 0.0);
}

/// The buttons' last sub-modes: each button keeps its own, the default
/// (0, an older record) is the stock's entries.
#[test]
fn submem_per_button() {
    assert_eq!((submem::coupling(0, false), submem::coupling(0, true)), (0, 0));
    assert_eq!((submem::cont_diode(0), submem::hz_temp(0)), (12, 14));
    // VAC, then continuity: both kept.
    let m = submem::note(0, 0, 1);
    let m = submem::note(m, 11, 0);
    assert_eq!((submem::coupling(m, false), submem::cont_diode(m)), (1, 11));
    // mV AC+DC (mode 3, sub 2), A AUTO, temperature.
    let m = submem::note(m, 3, 2);
    let m = submem::note(m, 8, 3);
    let m = submem::note(m, 15, 0);
    assert_eq!((submem::coupling(m, false), submem::coupling(m, true), submem::hz_temp(m)), (2, 3, 15));
    assert_eq!(submem::cont_diode(m), 11);
    // Ohm, capacitance, the power meter code: nothing changes.
    for f in [10, 13, pw::FUNC] {
        assert_eq!(submem::note(m, f, 1), m);
    }
    // Back to diode / Hz / DC.
    let m = submem::note(submem::note(submem::note(m, 12, 0), 14, 0), 1, 0);
    assert_eq!((submem::coupling(m, false), submem::cont_diode(m), submem::hz_temp(m)), (0, 12, 14));
    assert!(m <= 0x3F);
}

/// A steady ramp at 7 Hz (5 uF on 600 uF) for 1 h of 1.6 s counter
/// windows: the rate stays 7 Hz past the old u32 tick sum's wrap
/// (~874 s) and the sums stay bounded.
#[test]
fn cap_ctr_rate_steady_past_wrap() {
    let tick = 4_915_280.0f64; // CTA, per s
    let (hz, win) = (7.0f64, 8_000_100u32);
    let ctb = (hz * win as f64 / tick).round() as u32;
    let want = ctb as f32 / win as f32 * 4915.28;
    let mut acc = (0u32, 0u32);
    for i in 0..(3600.0 * tick / win as f64) as u32 {
        // Mid-window (half the ticks), then the window's end.
        let (_, rs, k, _) = cap_ctr_rate(acc, ctb / 2, win / 2);
        assert!(!rs);
        // (11 periods a window: the half window counts 5 of them.)
        assert!((k - want).abs() < 0.1 * want, "mid {i}: {k}");
        let (a, rs, k, n) = cap_ctr_rate(acc, ctb, win);
        assert!(rs && n >= 3);
        assert!((k - want).abs() < 1e-3 * want, "end {i}: {k}");
        acc = a;
        assert!(acc.1 <= (1 << 30) + win, "{acc:?}");
    }
    assert!(want < CAP_FAST_KHZ * 10.0 && want > CAP_FAST_KHZ);
    // A slow ramp (0.5 Hz: ~1 mF on 6 mF) stays under CAP_FAST_KHZ.
    let ctb = (0.5 * win as f64 / tick).round() as u32;
    let mut acc = (0u32, 0u32);
    for _ in 0..3000 {
        let (a, _, k, _) = cap_ctr_rate(acc, ctb, win);
        assert!(k < CAP_FAST_KHZ, "{k}");
        acc = a;
    }
}

/// A triangle ramp (2 mV / 50 ms, 30 mV swing, up 1 % steeper) with
/// noise: the pair value is final within 1 % in under 2 s.
#[test]
fn cap_seg_triangle() {
    let mut g = CapSeg::new();
    let k = 1000.0 * 0.04; // C 1000 uF at 0.04 mV / ms
    let (mut v, mut up, mut fin_t) = (0.0f32, false, None);
    for i in 0..200u64 {
        let s = if up { 2.02 } else { 2.0 };
        v += if up { s } else { -s };
        if v <= -30.0 { up = true }
        if v >= 0.0 { up = false }
        let noise = (((i * 7919) % 13) as f32 - 6.0) * 0.03;
        if let Some((c, fin)) = g.add(i * 50, v + noise, k) {
            if fin {
                assert!((c - 995.0).abs() < 10.0, "{c} at {i}");
                fin_t.get_or_insert(i * 50);
            }
        }
    }
    assert!(fin_t.is_some_and(|t| t < 2000), "{fin_t:?}");
}

#[test]
fn ring_inc_keeps_turning() {
    let mut n = 0u8;
    for i in 1..2000u32 {
        let p = n;
        n = ring_inc(n);
        assert_eq!((p as usize + 1) % CAP_RING, n as usize % CAP_RING, "poll {i}");
        assert_eq!((p as usize + 1) % 3, n as usize % 3);
        assert!(i < 24 || n as usize >= CAP_NORATIO_N);
    }
}

#[test]
fn format_never_overruns() {
    let mut b = [0u8; 16];
    assert_eq!(format(&mut b, 1.5, 3), "1.500");
    assert_eq!(format(&mut b, -0.25, 2), "-0.25");
    assert_eq!(format(&mut b, 12345.0, 0), "12345");
    // Too long for 16 bytes (a limit of 1E20 set over SCPI): all nines.
    assert_eq!(format(&mut b, 1e20, 3), "99999999999.999");
    assert_eq!(format(&mut b, -1e20, 3), "-99999999999.999");
    assert_eq!(format(&mut b, 9.9e37, 0), "999999999999999");
    assert_eq!(format(&mut b, f32::INFINITY, 1), "9999999999999.9");
    assert_eq!(format(&mut b, f32::NEG_INFINITY, 0), "-999999999999999");
    assert_eq!(format(&mut b, f32::NAN, 2), "0.00");
}

#[test]
fn format_no_negative_zero() {
    let mut b = [0u8; 16];
    // #113: open DC V leads, a few uV below 0 at 4 decimals.
    assert_eq!(format(&mut b, -0.000_04, 4), "0.0000");
    assert_eq!(format(&mut b, -0.000_06, 4), "-0.0001");
    // The extra digit (dec + 1): -10 uV keeps its sign.
    assert_eq!(format(&mut b, -0.000_01, 5), "-0.00001");
    assert_eq!(format(&mut b, -0.4, 0), "0");
    assert_eq!(format(&mut b, -1.25, 1), "-1.3");
    assert_eq!(format(&mut b, 0.0, 3), "0.000");
}

#[test]
fn ohm_r0_gain_from_r1() {
    // The dumped unit's record: r0 slot 1.005 (never calibrated), r1
    // 1.002732, the DC mV x10 / x1 gain ratio 0.9895.
    let (g0, g1, m10, m1) = (1.005f32, 1.002_732f32, 0.9895f32, 1.0f32);
    assert_eq!(ohm_row_gain(1, g1, g1, m10, m1), g1);
    assert_eq!(ohm_row_gain(3, 0.993751, g1, m10, m1), 0.993751);
    assert_eq!(ohm_row_gain(0, g0, g1, m10, m1), ohm_row_gain(0, 1.0, g1, m10, m1));
    // Device 2026-10-26, PA2 open: (r1, r0 as read with r1's gain x
    // 1.0291) at 10 / 20 / 50 ohm. With the record's ratio r0 is within
    // 0.2 % of r1.
    for (r600, r60) in [(9.1141f32, 9.4608f32), (19.0848, 19.8285), (49.4137, 51.3537)] {
        let fixed = r60 / (g1 * 1.0291) * ohm_row_gain(0, g0, g1, m10, m1);
        assert!((fixed / r600 - 1.0).abs() < 0.002, "{fixed} vs {r600}");
    }
    // No record: the plain stock scale.
    assert_eq!(ohm_row_gain(0, 1.0, 1.0, 1.0, 1.0), 1.0);
    // The r0 row: the r1 row with OPS1 (R25 bit 0).
    let mut r1 = CFG_F10_P8CLR[1];
    r1[5] |= 1;
    assert_eq!(OHM_R0_ROW, r1);
}

#[test]
fn ohm600_row_and_cycle() {
    // The r5 row with R22 200 ms, R28 PB6 - AGND and R31 AGNDP9; phase
    // A's R32 (OP1 on PB0) is the row's own.
    let r5 = CFG_F10_P8CLR[5];
    let d: Vec<usize> = (0..hy::CFG_LEN).filter(|&i| OHM600_ROW[i] != r5[i]).collect();
    assert_eq!(d, vec![0x02, 0x08, 0x11]);
    assert_eq!(OHM600_ROW[0x11] & 0x0F, 3);
    assert_eq!(OHM600_ROW[0x12], OHM600_R32[0]);
    let code = |v: f32| (v / OHM600_V) as i32;
    // Device 2026-10-28, 5.5693 Mohm on another meter: Vx 0.374876 V,
    // Vfb 1.047889 V. Per phase 2 results dropped (a switch transient
    // first), the median of 3 (one spike in it).
    let mut o = Ohm600::NEW;
    let mut done = None;
    let mut sw = vec![];
    for v in [0.30, 0.3749, 0.374876, 0.3790, 0.374870] {
        sw.extend(o.step(code(v), &mut done));
    }
    assert_eq!(sw, vec![0x39]);
    assert!(done.is_none());
    for v in [1.04, 1.0478, 1.047889, 1.047880, 1.047895] {
        sw.extend(o.step(code(v), &mut done));
    }
    assert_eq!(sw, vec![0x39, 0x3C]);
    let (a, b) = done.unwrap();
    let k = o.kohm(a, b, 1.03).unwrap();
    assert!((k / 5570.12 - 1.0).abs() < 2e-4, "{k}");
    // 600 Mohm: Vx = Vfb * 600 / 610; above 1.03 x 600 Mohm, no drop
    // and a jack driven above FB are OL.
    let vf = 1.0475f32;
    let k = o.kohm(code(vf * 600.0 / 610.0), code(vf), 1.03).unwrap();
    assert!((k / 600_000.0 - 1.0).abs() < 1e-3, "{k}");
    assert!(o.kohm(code(vf * 700.0 / 710.0), code(vf), 1.03).is_none());
    assert!(o.kohm(code(vf), code(vf), 1.03).is_none());
    assert!(o.kohm(code(1.06), code(vf), 1.03).is_none());
    // The offset is taken off the drop: +17 uV at 600 Mohm is +0.1 %.
    o.off = 17e-6;
    let k2 = o.kohm(code(vf * 600.0 / 610.0), code(vf), 1.03).unwrap();
    assert!((k2 / k - 1.001).abs() < 2e-4, "{k2} {k}");
    // keep 1, skip 0: every result ends a phase.
    let mut o = Ohm600 { skip: 0, keep: 1, ..Ohm600::NEW };
    assert_eq!(o.step(1, &mut done), Some(0x39));
    assert_eq!(o.step(2, &mut done), Some(0x3C));
    assert_eq!(done, Some((1, 2)));
}

#[test]
fn ns_conductance() {
    let code = |v: f32| (v / OHM600_V) as i32;
    let o = Ohm600::NEW;
    // 1 Gohm against Rref 10 Mohm at Vfb 1.05 V: Vx = 1.05 * 1000 / 1010,
    // G = 1 nS.
    let vf = 1.05;
    let vx = vf * 1000.0 / 1010.0;
    let g = o.ns(code(vx), code(vf), 60.0).unwrap();
    assert!((g - 1.0).abs() < 0.01, "{g}");
    // 16.67 Mohm: 60 nS; 20 Mohm: 50 nS; above 60 nS: OL.
    let vx = vf * 20.0 / 30.0;
    assert!((o.ns(code(vx), code(vf), 60.0).unwrap() - 50.0).abs() < 0.1);
    let vx = vf * 10.0 / 20.0;
    assert!(o.ns(code(vx), code(vf), 60.0).is_none());
    // Open leads: no drop, 0 nS; the jack at COM (a short): OL.
    assert!(o.ns(code(vf), code(vf), 60.0).unwrap().abs() < 0.01);
    assert!(o.ns(0, code(vf), 60.0).is_none());
    // A learned leak (21.6 Gohm = 0.046 nS) comes off.
    let o = Ohm600 { leak: 1.0 / 21.6e9, ..Ohm600::NEW };
    let vx = vf * 100_000.0 / 100_010.0; // 100 Gohm: 0.01 nS
    let g = o.ns(code(vx), code(vf), 60.0).unwrap();
    assert!((g - (0.01 - 0.0463)).abs() < 0.005, "{g}");
    // The nS range shares the 600 Mohm hardware; no rate window.
    assert!(is_ohm600(10, OHMNS) && is_ns(10, OHMNS) && !is_ns(10, OHM600));
    assert_eq!(avg_cfg(Rate::Medium, false, 10, OHMNS), None);
    assert_eq!(ohm_test_current(OHMNS, 0), Some(OHM600_ISC));
}

#[test]
fn ohm600_average() {
    let mut o = Ohm600::NEW;
    assert_eq!(o.average(100_000.0, 1.0), 100_000.0);
    assert_eq!(o.average(101_000.0, 1.0), 100_500.0);
    // A step over 2 %: the mean starts over.
    assert_eq!(o.average(110_000.0, 1.0), 110_000.0);
    assert_eq!(o.hn, 1);
    for k in [110_100.0, 110_200.0, 110_300.0, 110_400.0] {
        o.average(k, 1.0);
    }
    // The last OHM600_AVG (4) only.
    assert_eq!(o.hn as usize, OHM600_AVG);
    assert!((o.average(110_500.0, 1.0) - 110_350.0).abs() < 1.0);
}

#[test]
fn ohm600_digits() {
    // The decade's 6000-count format; 3 % hysteresis at 6 / 60 Mohm once
    // two readings are in.
    let mut o = Ohm600 { hn: 2, ..Ohm600::NEW };
    assert_eq!(o.decimals(5.57), 3);
    assert_eq!(o.decimals(6.1), 3);
    assert_eq!(o.decimals(6.2), 2);
    assert_eq!(o.decimals(5.9), 2);
    assert_eq!(o.decimals(5.8), 3);
    assert_eq!(o.decimals(412.3), 1);
    assert_eq!(o.decimals(59.0), 1);
    assert_eq!(o.decimals(58.0), 2);
    // The first reading of a window takes its decade at once.
    let mut o = Ohm600 { dec: 1, hn: 1, ..Ohm600::NEW };
    assert_eq!(o.decimals(5.9), 3);
    // The extra digit at 3 decimals is 0.0001 Mohm = 0.1 kohm. Device
    // 2026-10-28: 5.5705 Mohm with a reading sd of 0.0002 Mohm, so a
    // mean of 4 at 0.1 kohm: shown.
    let mut o = Ohm600::NEW;
    for k in [5570.5, 5570.7, 5570.4, 5570.6] {
        o.average(k, 1.0);
    }
    assert!(o.ext(3));
    // Twice that spread: not at 3 decimals, at 2 (1 kohm).
    let mut o = Ohm600::NEW;
    for k in [5570.0, 5570.6, 5569.8, 5570.9] {
        o.average(k, 1.0);
    }
    assert!(!o.ext(3));
    assert!(o.ext(2));
    // Not before the window is full.
    let mut o = Ohm600::NEW;
    o.average(5570.0, 1.0);
    assert!(!o.ext(1));
    // Hysteresis: a mean sd of 1.0 digit keeps it on, does not turn it on.
    let mut o = Ohm600::NEW;
    for k in [5570.0, 5570.2, 5569.8, 5570.0] {
        o.average(k, 1.0);
    }
    // sd 0.163 kohm, of the mean 0.082: 0.82 digit at 3 decimals.
    assert!(!o.ext(3));
    o.ext_on = true;
    assert!(o.ext(3));
}

#[test]
fn ohm600_learn_guards() {
    let code = |v: f32| (v / OHM600_V) as i32;
    let vf = 1.0479f32;
    // The jack above FB (a charged capacitor, a source): never learned.
    let mut o = Ohm600::NEW;
    for _ in 0..4 {
        o.learn(code(1.30), code(vf));
    }
    assert_eq!(o.leak, 0.0);
    // A row write restarts the open run: the first open pair after it
    // is skipped again.
    let (a, b) = (code(vf - 485e-6), code(vf));
    o.learn(a, b);
    o.restart();
    o.learn(a, b);
    assert_eq!(o.leak, 0.0);
    o.learn(a, b);
    assert!(o.leak > 0.0);
    // Frozen (a DBG:OHM6 leak value): open readings leave it.
    o.leak = 1e-11;
    o.learn_on = false;
    o.learn(a, b);
    o.learn(a, b);
    assert_eq!(o.leak, 1e-11);
}

#[test]
fn ohm600_leak() {
    let code = |v: f32| (v / OHM600_V) as i32;
    let vf = 1.0479f32;
    // Device 2026-10-28, open leads: Vfb - Vx = 485 uV (48.5 pA at
    // 1.0474 V). The first open pair is skipped, then it is learned.
    let mut o = Ohm600::NEW;
    let (a, b) = (code(vf - 485e-6), code(vf));
    o.learn(a, b);
    assert_eq!(o.leak, 0.0);
    o.learn(a, b);
    let r_leak = 1.0 / o.leak;
    assert!((r_leak / 21.6e9 - 1.0).abs() < 0.01, "{r_leak}");
    // 600 Mohm in parallel with that leak: the drop carries both
    // currents; the reading is the 600 Mohm.
    let rx = 600e6f32;
    let rp = rx * r_leak / (rx + r_leak);
    let a = code(vf * rp / (rp + 1e7));
    let k = o.kohm(a, code(vf), 1.03).unwrap();
    assert!((k / 600_000.0 - 1.0).abs() < 1e-3, "{k}");
    // Without the leak it reads ~2.7 % low.
    let k0 = Ohm600::NEW.kohm(a, code(vf), 1.03).unwrap();
    assert!((k0 / 600_000.0 - 0.973).abs() < 0.003, "{k0}");
    // A resistor on the jacks (a drop far above the threshold) leaves it
    // and restarts the open run.
    let l = o.leak;
    o.learn(code(0.3749), code(vf));
    assert_eq!(o.leak, l);
    o.learn(a, b);
    assert_eq!(o.leak, l);
}

#[test]
fn ohm600_test_current() {
    assert_eq!(ohm_test_current(OHM600, 0), Some(OHM600_ISC));
    assert_eq!(ohm_test_current(OHM600, 1), Some(OHM600_ISC));
    assert_eq!(ohm_test_current(6, 0), None);
}

#[test]
fn freq_glitch_source_loses() {
    // Clean 40 Hz on one source, 13.334 / 26.668 Hz at 100 % duty on the
    // other (device, AC+DC -> Hz): the clean source wins every time.
    let f = 0.040002;
    assert!(!freq_glitch(f, 50.0));
    assert!(freq_glitch(0.013334, 100.0) && freq_glitch(0.026668, 99.96) && !freq_glitch(0.04, 0.2) && !freq_glitch(0.04, 99.9));
    assert!(!freq_glitch(0.0, 100.0)); // no signal: 0 Hz, not a glitch
    let clean = freq_change(f, 50.0, f);
    for (g, d) in [(0.013334f32, 100.0f32), (0.026668, 100.0)] {
        assert!(freq_change(g, d, g) > clean);
        assert!(freq_change(g, d, 0.0) > clean);
    }
    // No history after a function change: a clean first result (change
    // from 0) still beats a glitch.
    assert!(freq_change(f, 50.0, 0.0) < freq_change(0.013334, 100.0, 0.013334));
}

/// `Freq::take`'s gate kinds besides Gate::Done: quiet (no edge for
/// FREQ_NOEDGE_MS), empty (no edge within the limit), late (counts, no end).
const Q: Gate = Gate::Quiet;
const E: Gate = Gate::Empty;
const L: Gate = Gate::Late;

fn freq0() -> Freq {
    Freq { next: 0, src_alt: false, fresh: false, seen: [false; 2], zc: [0; 2], shown: false, last: [0.0; 2], lastd: [0.0; 2], change: [1e6; 2], f_khz: f32::NAN, duty: f32::NAN, range: 0, t0: 0, lastn: [0; 2], n: 0, prev: f32::NAN, conf: [false; 2], prov: false, hf_ok: false, hf_t: 0 }
}

#[test]
fn freq_take_zero_is_no_result() {
    let f = 0.0400017f32;
    // Device d2aff22: source 0 reads 0 Hz / 0 % in its first gates,
    // source 1 the signal. Entry order as poll_freq_mode: 1, 0, 1, 0.
    let mut q = freq0();
    assert_eq!(q.take(1, f, 50.0, 1, Gate::Done), FreqPick::Src(1));
    assert_eq!(q.take(0, 0.0, 0.0, 1, E), FreqPick::Src(1));
    assert_eq!(q.take(1, f, 50.0, 1, Gate::Done), FreqPick::Src(1));
    assert_eq!(q.take(0, 0.0, 0.0, 1, Gate::Done), FreqPick::Src(1)); // f 0: no result even when "whole"
    assert_eq!(q.lastd[1], 50.0);
    // Source 0 first with 0, then source 1 with 0 too: nothing (not 0.000 Hz).
    let mut q = freq0();
    assert_eq!(q.take(0, 0.0, 0.0, 1, E), FreqPick::None);
    assert_eq!(q.take(1, 0.0, 0.0, 1, E), FreqPick::None);
    assert_eq!(q.take(0, 0.0, 0.0, 1, E), FreqPick::None);
    // ... no signal: both counted nothing twice -> 0.000 Hz.
    assert_eq!(q.take(1, 0.0, 0.0, 1, E), FreqPick::NoSignal);
    // A signal comes: shown at once.
    assert_eq!(q.take(0, f, 50.0, 1, Gate::Done), FreqPick::Src(0));
    // It goes away: one empty gate each is enough now.
    assert_eq!(q.take(1, 0.0, 0.0, 1, E), FreqPick::Src(0));
    assert_eq!(q.take(0, 0.0, 0.0, 1, E), FreqPick::NoSignal);
    // An incomplete gate (`ok` false) with a value is no result either.
    let mut q = freq0();
    assert_eq!(q.take(1, 0.013, 30.0, 1, E), FreqPick::None);
    // A glitch is no result, and does not count as "no signal".
    assert_eq!(q.take(0, 0.013334, 100.0, 1, Gate::Done), FreqPick::None);
    assert_eq!(q.take(1, 0.0, 0.0, 1, E), FreqPick::None);
    assert_eq!(q.take(0, 0.013334, 100.0, 1, Gate::Done), FreqPick::None);
    assert_eq!(q.take(1, 0.0, 0.0, 1, E), FreqPick::None);
    // Both clean and equal: the tie stays with one of them (source 0).
    let mut q = freq0();
    q.take(1, f, 50.0, 1, Gate::Done);
    assert_eq!(q.take(0, f, 50.0, 1, Gate::Done), FreqPick::Src(0));
}

/// A simulated reciprocal gate (DS-HY3131 14, the emulator's model): the
/// restart at t = 0, the gate opens on the first rising edge at `ph` s,
/// CTA counts SYSCLK from 0xfc0000 and stops on the first edge after the
/// overflow. Checks as `Dmm::freq_gate` (350 ms, then every 20 ms) until
/// a result or a timeout: (time ms, Gate, f kHz).
fn sim_gate(hz: f32, ph: f32, shown_khz: f32) -> (u32, Gate, f32) {
    const CLK: f64 = 4_915_280.0;
    let (hz, ph) = (hz as f64, ph as f64);
    let periods = if hz > 0.0 { (0.0533333 * hz).ceil().max(1.0) } else { 0.0 };
    let stop = ph + periods / hz.max(1e-9);
    let mut t = FREQ_CHECK_MS as u32;
    loop {
        let ts = t as f64 / 1000.0;
        let (ctb, ctc, cta) = if hz <= 0.0 || ts < ph {
            (0, 0, 0xFC_0000)
        } else {
            let te = ts.min(stop);
            let ticks = ((te - ph) * CLK) as u32;
            let cyc = if ts >= stop { periods } else { ((ts - ph) * hz).floor() };
            (cyc as u32, ticks / 2, (0xFC_0000 + ticks) & 0xFF_FFFF)
        };
        // The second CTA read, 50 us later.
        let cta2 = if hz <= 0.0 || ts < ph || ts >= stop { cta } else { cta + 245 };
        let g = gate_check(ctc, ctb, cta, cta2, t, shown_khz);
        if g != Gate::Wait {
            let (f, _) = counter_vals(ctc, ctb, cta);
            return (t, g, f);
        }
        t += FREQ_RECHECK_MS as u32;
    }
}

#[test]
fn freq_gate_low_frequencies() {
    // 0.5 .. 50 Hz, the opening edge anywhere in the first period: a
    // whole gate, within two periods + 53.3 ms (+ a recheck), at most
    // 350 ms above ~6.7 Hz; f to 10 ppm.
    for hz in [0.5f32, 1.0, 2.0, 5.0, 10.0, 50.0, 1000.0] {
        for k in 0..8 {
            let ph = k as f32 / 8.0 / hz;
            for shown in [f32::NAN, 0.0, hz / 1000.0] {
                let (t, g, f) = sim_gate(hz, ph, shown);
                assert_eq!(g, Gate::Done, "{hz} Hz ph {ph} shown {shown}");
                assert!((f * 1000.0 - hz).abs() <= hz * 1e-5, "{hz} Hz: {f} kHz");
                let worst = (2000.0 / hz + 53.4).max(FREQ_CHECK_MS as f32) + FREQ_RECHECK_MS as f32;
                assert!(t as f32 <= worst, "{hz} Hz: {t} ms > {worst}");
                if hz > 6.8 {
                    assert_eq!(t, FREQ_CHECK_MS as u32, "{hz} Hz");
                }
            }
        }
    }
    // No signal: given up after FREQ_NOEDGE_MS, quiet (no signal at
    // once); with a 1 kHz value shown, at the first check (as before).
    assert_eq!(sim_gate(0.0, 0.0, f32::NAN).1, Gate::Quiet);
    assert!((FREQ_NOEDGE_MS..FREQ_NOEDGE_MS + FREQ_RECHECK_MS as u32).contains(&sim_gate(0.0, 0.0, f32::NAN).0));
    assert_eq!(sim_gate(0.0, 0.0, 1.0), (FREQ_CHECK_MS as u32, Gate::Empty, 0.0));
    // Below the range (0.2 Hz): no whole gate, given up.
    assert!(matches!(sim_gate(0.2, 1.0, f32::NAN).1, Gate::Empty | Gate::Quiet | Gate::Late));
}

#[test]
fn freq_gate_limits() {
    assert_eq!(gate_limit_ms(f32::NAN, false), FREQ_NOEDGE_MS);
    assert_eq!(gate_limit_ms(f32::NAN, true), FREQ_GATE_MAX_MS);
    assert_eq!(gate_limit_ms(0.0, true), FREQ_GATE_MAX_MS);
    // With counts the gate opened: the input may have slowed down.
    assert_eq!(gate_limit_ms(1.0, true), FREQ_GATE_MAX_MS);
    assert_eq!(gate_limit_ms(1.0, false), FREQ_CHECK_MS as u32); // 1 kHz
    assert!((1899..=1900).contains(&gate_limit_ms(0.002, false))); // 2 Hz: 3.5 x 500 + 150
    assert_eq!(gate_limit_ms(0.0005, true), FREQ_GATE_MAX_MS); // 0.5 Hz: 7.15 s capped
    assert_eq!(gate_limit_ms(0.0005, false), FREQ_NOEDGE_MS);
    // A gate still counting below the limit waits; past the overflow
    // but CTA moving is not over.
    assert_eq!(gate_check(5, 1, 0x00_1000, 0x00_1100, 400, f32::NAN), Gate::Wait);
    assert_eq!(gate_check(5, 1, 0x00_1000, 0x00_1000, 400, f32::NAN), Gate::Done);
    assert_eq!(gate_check(5, 1, 0xFD_0000, 0xFD_0000, 400, f32::NAN), Gate::Wait);
    assert_eq!(gate_check(5, 0, 0x00_1000, 0x00_1100, 4400, f32::NAN), Gate::Late);
}

#[test]
fn freq_take_step() {
    // Device 2026-10-26, 1 Hz -> 0.5 Hz: a gate across the step read
    // 1.402781 Hz (an input period cut short), then the slower gates
    // were given up. Poll order as poll_freq_mode (sources 1, 0, ...);
    // `f_khz` as poll_freq_mode sets it.
    let mut q = freq0();
    let mut show = |q: &mut Freq, i: usize, f: f32, g: Gate| -> (FreqPick, bool) {
        let p = q.take(i, f, 50.0, 1, g);
        match p {
            FreqPick::Src(b) => q.f_khz = q.last[b],
            FreqPick::NoSignal => q.f_khz = 0.0,
            FreqPick::None => {}
        }
        (p, q.prov)
    };
    // Entry: the first value is final at once.
    assert_eq!(show(&mut q, 1, 0.001, Gate::Done), (FreqPick::Src(1), false));
    assert_eq!(show(&mut q, 0, 0.001, Gate::Done), (FreqPick::Src(0), false));
    // The step: 1.4 Hz wins on change (source 0 had no earlier value),
    // grey.
    assert_eq!(show(&mut q, 1, 0.0014028, Gate::Done), (FreqPick::Src(1), true));
    assert_eq!(show(&mut q, 0, 0.0, L), (FreqPick::Src(1), true));
    // A late gate (counts, no end) is not "no signal".
    assert_eq!(show(&mut q, 1, 0.0, L), (FreqPick::None, true));
    // 0.5 Hz: grey until a second gate agrees.
    assert_eq!(show(&mut q, 0, 0.0005, Gate::Done), (FreqPick::Src(0), true));
    assert_eq!(show(&mut q, 1, 0.000500011, Gate::Done).1, false);
    // No edge within 3.5 periods of the shown value: no signal, grey;
    // the next one (quiet, or empty again) is final.
    let mut q = freq0();
    show(&mut q, 1, 0.01, Gate::Done);
    assert_eq!(show(&mut q, 0, 0.0, E), (FreqPick::Src(1), false));
    assert_eq!(show(&mut q, 1, 0.0, E), (FreqPick::NoSignal, true));
    assert_eq!(show(&mut q, 0, 0.0, Q), (FreqPick::NoSignal, false));
    // The signal back: its first value is final.
    assert_eq!(show(&mut q, 1, 0.01, Gate::Done), (FreqPick::Src(1), false));
    // A quiet gate (2.2 s without an edge) right after a value: grey too.
    let mut q = freq0();
    show(&mut q, 1, 0.001, Gate::Done);
    assert_eq!(show(&mut q, 0, 0.0, Q), (FreqPick::Src(1), false));
    assert_eq!(show(&mut q, 1, 0.0, Q), (FreqPick::NoSignal, true));
    assert_eq!(show(&mut q, 0, 0.0, Q), (FreqPick::NoSignal, false));
    // After a grey no signal the next value is final at once.
    let mut q = freq0();
    show(&mut q, 1, 0.001, Gate::Done);
    show(&mut q, 0, 0.0, Q);
    show(&mut q, 1, 0.0, Q);
    assert_eq!(show(&mut q, 1, 0.0005, Gate::Done), (FreqPick::Src(1), false));
}

#[test]
fn freq_extra_digit() {
    // One tick of the gate against one count of the extra digit.
    assert!(freq_ext(10.0, 3, 491_520)); // 10 Hz, 100 ms: 0.00002 Hz
    assert!(!freq_ext(50.0, 3, 294_912)); // 50 Hz, 60 ms: 0.00017 Hz
    assert!(freq_ext(2.0, 3, 2_457_640)); // 2 Hz, 500 ms
    assert!(freq_ext(1.0, 4, 262_400)); // 1 kHz (kHz, 4 decimals): 0.0000038 kHz
    assert!(!freq_ext(5.0, 4, 262_400)); // 5 kHz: 0.000019 kHz
    assert!(!freq_ext(10.0, 3, 0)); // no gate
}

#[test]
fn freq_take_quiet_gate() {
    // One quiet gate (2.2 s without counts) is no signal at once after
    // an entry; a source with a clean value keeps showing it.
    let mut q = freq0();
    assert_eq!(q.take(1, 0.0, 0.0, 0, Q), FreqPick::NoSignal);
    let mut q = freq0();
    assert_eq!(q.take(1, 0.04, 50.0, 300_000, Gate::Done), FreqPick::Src(1));
    assert_eq!(q.take(0, 0.0, 0.0, 0, Q), FreqPick::Src(1));
    let mut q = freq0();
    q.take(1, 0.002, 50.0, 2_457_640, Gate::Done);
    assert_eq!(q.lastn[1], 2_457_640);
}

#[test]
fn ctr_valid_gate() {
    assert!(ctr_valid(3, 0x01_2000)); // whole gate: CTA past the overflow
    assert!(!ctr_valid(0, 0x01_2000)); // no edges
    assert!(!ctr_valid(2, 0xFD_0000)); // the 53.3 ms not run out
}

#[test]
fn freq_best_source() {
    let c = [1e6f32; 2];
    // No clean result yet: nothing; one source alone: that one.
    assert_eq!(freq_best([false, false], [0.0; 2], c), None);
    assert_eq!(freq_best([true, false], [0.04, 0.0], c), Some(0));
    assert_eq!(freq_best([false, true], [0.0, 0.04], c), Some(1));
    // Both: the smaller change (ties: source 0).
    assert_eq!(freq_best([true; 2], [0.04, 0.0401], [1e-5, 1e-4]), Some(0));
    assert_eq!(freq_best([true; 2], [0.04, 0.0401], [1e-4, 1e-5]), Some(1));
    assert_eq!(freq_best([true; 2], [0.04, 0.04], c), Some(0));
    // A source at 1/2, 1/3, 2/3 of the other loses, however steady.
    for lo in [0.02f32, 0.013334, 0.026668] {
        assert_eq!(freq_best([true; 2], [lo, 0.040002], [0.0, 1e-3]), Some(1), "{lo}");
        assert_eq!(freq_best([true; 2], [0.040002, lo], [1e-3, 0.0]), Some(0), "{lo}");
    }
    // Not near a ratio, or no signal on one: by the change.
    assert_eq!(freq_best([true; 2], [0.03, 0.04], [0.0, 1e-3]), Some(0));
    assert_eq!(freq_best([true; 2], [0.0, 0.04], [1e6, 1e-3]), Some(1));
    assert_eq!(freq_best([true; 2], [0.0, 0.0], c), Some(0));
}

#[test]
fn code_window_per_rate() {
    // MEDIUM = the stock-plus-+1-digit windows of before.
    assert_eq!(avg_cfg(Rate::Medium, false, 1, 0), Some((8, 120, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 3, 1), Some((8, 120, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 10, 2), Some((16, 150, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 10, 0), Some((16, 150, false)));
    assert_eq!(avg_cfg(Rate::Medium, false, 1, 3), None);
    // Ohm up to 60 Mohm (owner 2026-11-14); A / mA / uA (2026-11-21).
    assert_eq!(avg_cfg(Rate::Medium, false, 7, 0), Some((8, 120, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 8, 0), Some((16, 60, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 9, 1), Some((16, 57, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 10, 5), Some((16, 150, true)));
    assert_eq!(avg_cfg(Rate::Medium, false, 10, 6), Some((16, 240, true)));
    // SLOW: every AD1 DC range, longer.
    assert_eq!(avg_cfg(Rate::Slow, false, 1, 0), Some((16, 120, true)));
    assert_eq!(avg_cfg(Rate::Slow, false, 1, 3), Some((16, 120, false)));
    assert_eq!(avg_cfg(Rate::Slow, false, 7, 1), Some((16, 120, true)));
    assert_eq!(avg_cfg(Rate::Slow, false, 8, 1), Some((16, 60, true)));
    assert_eq!(avg_cfg(Rate::Slow, false, 9, 0), Some((16, 57, true)));
    assert_eq!(avg_cfg(Rate::Slow, false, 10, 3), Some((32, 150, true)));
    assert_eq!(avg_cfg(Rate::Slow, false, 10, 6), Some((16, 240, true)));
    // FAST, AC+DC, other functions: none.
    for m in [1, 3, 7, 8, 9, 10] {
        assert_eq!(avg_cfg(Rate::Fast, false, m, 1), None);
        assert_eq!(avg_cfg(Rate::Medium, true, m, 1), None);
    }
    for m in [0, 2, 4, 11, 12, 13, 14, 15] {
        assert_eq!(avg_cfg(Rate::Slow, false, m, 1), None);
    }
}

#[test]
fn extra_digit_only_with_a_full_window() {
    assert!(!ext_ok(true, 1));
    assert!(!ext_ok(true, AVG_FULL - 1));
    assert!(ext_ok(true, AVG_FULL));
    assert!(ext_ok(true, 32));
    assert!(!ext_ok(false, 32));
}

#[test]
fn extra_digit_layout_where_the_digit_can_appear() {
    // Every averaged range with the +1 digit, 600 Mohm and Hz keep the
    // layout; FAST, AC+DC and the ranges without the digit do not.
    for rate in Rate::ALL {
        for mode in 0..16u8 {
            for range in 0..8i8 {
                let can = rate_window(rate, false, mode, range).1 || is_ohm600(mode, range) || mode == 14;
                assert_eq!(ext_possible(rate, false, mode, range), can);
                assert!(!ext_possible(rate, true, mode, range));
            }
        }
    }
    assert!(ext_possible(Rate::Medium, false, 1, 2));
    assert!(!ext_possible(Rate::Fast, false, 1, 0));
    assert!(!ext_possible(Rate::Slow, false, 1, 3));
    assert!(!ext_possible(Rate::Slow, false, 3, 0));
    assert!(ext_possible(Rate::Slow, false, 10, 3));
    assert!(ext_possible(Rate::Slow, false, 10, 4));
    assert!(!ext_possible(Rate::Slow, false, 10, 0));
    assert!(ext_possible(Rate::Medium, false, 8, 0));
    assert!(ext_possible(Rate::Medium, false, 7, 1));
    assert!(!ext_possible(Rate::Fast, false, 7, 0));
}

#[test]
fn code_window_step_reset_and_convergence() {
    let mut a = Avg::new();
    // Noise of +-3 codes around 1000: the mean is exact once full.
    let mut m = 0.0;
    for i in 0..20 {
        m = a.push(if i % 2 == 0 { 1003 } else { 997 }, 8, 120);
    }
    assert_eq!(a.n, 8);
    assert_eq!(m, 1000.0);
    // Sub-code resolution: 1/n steps.
    let mut a = Avg::new();
    for x in [1000, 1001, 1001] {
        m = a.push(x, 8, 120);
    }
    assert!((m - 1000.6667).abs() < 1e-3);
    // A step of more than the threshold restarts the window at once.
    let mut a = Avg::new();
    for _ in 0..8 {
        a.push(1000, 8, 120);
    }
    assert_eq!(a.push(1200, 8, 120), 1200.0);
    assert_eq!(a.n, 1);
    // Within the threshold it is averaged in.
    assert_eq!(a.push(1300, 8, 120), 1250.0);
    // A window length change (rate change) restarts it.
    assert_eq!(a.push(1250, 16, 120), 1250.0);
    assert_eq!(a.n, 1);
    // 32 full-scale codes do not overflow.
    let mut a = Avg::new();
    for _ in 0..40 {
        m = a.push(8_388_607, 32, 120);
    }
    assert_eq!(m, 8_388_607.0);
}

#[test]
fn fr05_conversion_periods() {
    // The FR-05 table's times (datasheet: OSR * 30 / SYSCLK, x2 chopped).
    assert_eq!(hy::ad1_period_us_r22(OSR_EARLY), 100_000);
    assert_eq!(hy::ad1_period_us_r22(crate::fastvos::R22_FAST), 100_000);
    assert_eq!(hy::ad1_period_us_r22(crate::fastvos::R22_FAST_B), 100_000);
    assert_eq!(hy::ad1_period_us_r22(R22_MED), 200_000);
    assert_eq!(hy::ad1_period_us_r22(OSR_SLOW), 400_000);
    // Window spans (one reading per conversion in every rate): MEDIUM
    // V r0 8 (1.6 s), ohm r1 16 (6.4 s at 0x17); SLOW 16 (6.4 s), SLOW
    // ohm r0..r3 32 (12.8 s).
    let span = |r, m, g, r22| avg_cfg(r, false, m, g).unwrap().0 as u32 * hy::ad1_period_us_r22(r22);
    assert_eq!(span(Rate::Medium, 1, 0, R22_MED), 1_600_000);
    assert_eq!(span(Rate::Medium, 10, 1, OSR_SLOW), 6_400_000);
    assert_eq!(span(Rate::Slow, 1, 0, OSR_SLOW), 6_400_000);
    assert_eq!(span(Rate::Slow, 10, 3, OSR_SLOW), 12_800_000);
}

#[test]
fn rate_names_and_codes() {
    for (i, r) in Rate::ALL.iter().enumerate() {
        assert_eq!(Rate::from_u8(i as u8), Some(*r));
        assert_eq!(*r as usize, i);
    }
    assert_eq!(Rate::from_u8(3), None);
    assert_eq!(RATE_NAMES[Rate::Medium as usize], "MED");
}

/// The AC settle's flat test on the device's 40 Hz square tail (decaf60,
/// 600 -> 60 V: 4.821 / 4.790 V shown for 4.768 V; the 1 % step took
/// them) and on a steady AC part.
#[test]
fn acs_flat_tail_and_steady() {
    // the old rule took a 0.64 % fall as flat; now it is not
    assert!(!acs_flat(4.821, -1.0, 4.790, true));
    // the next AC phase: a 0.46 % fall over the DC phase gap
    assert!(!acs_flat(4.790, -1.0, 4.76784, false));
    // steady within the phase: rose, then fell 0.001 %
    assert!(acs_flat(4.76784, 0.022, 4.76786, true));
    assert!(acs_flat(4.76786, -0.00002, 4.76781, true));
    // a slow decay: falls of 0.04 % then 0.035 % (q 0.875): 0.25 % left
    assert!(!acs_flat(4.80, 0.0019, 4.7983, true));
    // a fast one: 0.04 % then 0.008 % (q 0.2): 0.002 % left
    assert!(acs_flat(4.80, 0.0019, 4.79962, true));
    // no previous result
    assert!(!acs_flat(-1.0, -1.0, 4.8, true));
    // the RMS window filling after an input step (device ad97fd7): rising is not flat
    assert!(!acs_flat(1.16636, -1.0, 2.38393, true));
    assert!(!acs_flat(0.07952, -1.0, 1.16636, true));
}

#[test]
fn interval_mean() {
    let (mut acc, mut last) = (0.0, None);
    ema_ms(&mut acc, &mut last, 1000);
    assert_eq!(acc, 0.0);
    ema_ms(&mut acc, &mut last, 1107);
    assert_eq!(acc, 107.0);
    for i in 2..40 {
        ema_ms(&mut acc, &mut last, 1000 + 107 * i);
    }
    assert!((acc - 107.0).abs() < 0.01);
}

#[test]
fn chain_settle_ends_where_single_steps_end() {
    let ov = 1.03;
    let v = [0.06f32, 0.6, 6.0, 60.0, 600.0, 1000.0];
    // The single steps, one at a time, as the old autorange.
    let walk = |mag: f32, mut i: usize, lo: usize, hi: usize| {
        loop {
            let n = if i < hi && mag > ov * v[i] {
                i + 1
            } else if i > lo && mag < 0.1 * v[i] / ov {
                i - 1
            } else {
                return i;
            };
            i = n;
        }
    };
    for &mag in &[0.0f32, 0.001, 0.0058, 0.0059, 0.05, 0.3, 0.62, 1.0, 5.0, 6.2, 30.0, 230.0, 640.0, 900.0] {
        for i in 0..6 {
            for (lo, hi) in [(0, 5), (2, 5), (0, 1)] {
                if i < lo || i > hi {
                    continue;
                }
                assert_eq!(chain_settle(mag, i, &v, lo, hi, ov), walk(mag, i, lo, hi), "{mag} from {i} ({lo}..{hi})");
            }
        }
    }
    // 1 V from 1000 V: one jump to 6 V; 230 V from 6 V: to 600 V.
    assert_eq!(chain_settle(1.0, 5, &v, 0, 5, ov), 2);
    assert_eq!(chain_settle(230.0, 2, &v, 0, 5, ov), 4);
    // Down only (hi = the current range) never goes up.
    assert_eq!(chain_settle(30.0, 2, &v, 0, 2, ov), 2);
    // The mV floor without V -> mV.
    assert_eq!(chain_settle(0.001, 5, &v, 2, 5, ov), 2);
}

#[test]
fn acdc_down_needs_the_other_part() {
    // After a reset nothing is known: no step down on one part (the DC
    // phase's hypot(0, DC) of a pure AC signal).
    assert!(!acdc_down_ok(0, 1));
    assert!(!acdc_down_ok(0, 2));
    // The DC part alone does not let the DC phase step down; the AC
    // part does (bit 0), and vice versa for an AC-phase step (bit 1).
    assert!(!acdc_down_ok(2, 1));
    assert!(acdc_down_ok(1, 1));
    assert!(acdc_down_ok(3, 1));
    assert!(!acdc_down_ok(1, 2));
    assert!(acdc_down_ok(3, 2));
}
