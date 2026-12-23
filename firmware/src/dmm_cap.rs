//! Capacitance (dmm.rs `Dmm`): the ramp method, the discharge, the ranges;
//! the temperature functions' readings.

use crate::num::F32Ops;
use super::*;

impl Dmm {
    pub(super) fn poll_temp(&mut self, now: u64) -> Option<Reading> {
        let ad1 = self.ad1()?;
        match self.t_phase {
            0 => {
                self.t_code_a = ad1;
                hy::write(0x33, &[0xAE]);
                self.t_phase = 1;
                self.deadline = now + 700;
                None
            }
            1 => {
                // User offset of the thermocouple sensor on the cold junction:
                // T = Tcj - 26 + T_tc(Vtc), so it shifts T by the same amount
                // and also corrects the CJ readout (community: the internal
                // sensor itself reads 3.6..6 C low on early units).
                self.t_cj = (self.t_code_a - ad1) as f32 / 640_000.0 * 314.15 - 289.15 + cal(0x194, 0.0) + self.t_offs(0);
                self.t_cj_at = now.max(1);
                hy::write(0x33, &[0xAC]);
                self.t_phase = 2;
                self.deadline = now + 800;
                None
            }
            _ => {
                let vtc = ad1 as f32 * cal(0x24, 1.0) * 1.25 / 0.9 * 100.0 / AD1_DIV - cal(0x2C, 0.0);
                let mut i = 1;
                while i < 14 && TC_K_MV[i + 1] < vtc {
                    i += 1;
                }
                let t_tc = (i as f32 - 2.0 + (vtc - TC_K_MV[i]) / (TC_K_MV[i + 1] - TC_K_MV[i])) * 100.0;
                let t = self.t_cj - 26.0 + t_tc;
                self.sent.v_side(now, vtc.abs() > sentinel::T_VDRV_MV);
                hy::write(0x33, &[0xAF]);
                self.t_phase = 0;
                self.deadline = now + 700;
                let ol = !(-40.0..=1000.0).contains(&t);
                // One unit everywhere (owner: no second deg F readout).
                let (td, u) = self.t_disp(t);
                let mut rd = self.reading(if ol { Val::ol(1, u) } else { Val::new(td, 1, u) }, td);
                rd.aux1 = Some(Val::new(self.t_disp(self.t_cj).0, 1, u));
                Some(rd)
            }
        }
    }

    /// Resistive temperature sensor on the ohm path (see the T_NAMES notes).
    pub(super) fn poll_rtd(&mut self, clk: &mut Clock, now: u64) -> Option<Reading> {
        let ad1 = self.ad1()?;
        let r = self.range.clamp(1, 6) as usize;
        let ohm = ((ad1.unsigned_abs() as f32) * cal(0x124 + 4 * r as u32, 1.0) * OHM_RREF[r] / 0.9 / AD1_DIV
            - cal(0x144, 0.0))
            * 1e3;
        self.t_res = ohm;
        // V_GATE (sentinel.rs): the ohm path's LIVE? sign says V-COM is driven.
        self.sent.v_side(now, ad1 < -LIVE_CODE);
        let lim = self.factor() * OHM_DEC[r] * 1e3;
        let (r0, beta) = self.t_params();
        if self.t_sensor >= 3 {
            // NTC range policy: up at 95 % of full scale (before OL at 103 %),
            // down below 8.5 % (= 85 % of the lower range), two readings in a
            // row; r2..r6. Every candidate range keeps the sensor power far
            // below 0.1 mW, so the choice is about resolution (t_excitation).
            let to = if ohm > 0.95 * lim && r < 6 {
                r + 1
            } else if ohm < 0.085 * lim && r > 2 {
                r - 1
            } else {
                r
            };
            if to != r {
                self.t_votes += 1;
                if self.t_votes >= 2 {
                    self.t_votes = 0;
                    self.range = to as i8;
                    self.write_config(clk);
                    self.deadline = now + 300;
                    return None;
                }
            } else {
                self.t_votes = 0;
            }
        }
        let t = if ohm > self.over() * lim {
            None
        } else if self.t_sensor <= 2 {
            pt_temp(ohm / r0)
        } else {
            ntc_temp(ohm, r0, beta)
        };
        let t = t.map(|t| t + self.t_offs(self.t_sensor));
        if let Some(t) = t {
            if self.t_phase == 0 {
                self.t_phase = 1;
                self.t_ema = t;
            } else {
                ema(0.5, 0.3, t, &mut self.t_ema);
            }
        } else {
            self.t_phase = 0;
        }
        let (tv, c) = self.t_disp(self.t_ema);
        let mut rd = self.reading(if t.is_some() { Val::new(tv, 2, c) } else { Val::ol(2, c) }, tv);
        rd.aux1 = Some(if ohm > self.over() * lim {
            Val::ol(2, "\u{3a9}")
        } else if ohm < 1e3 {
            Val::new(ohm, 2, "\u{3a9}")
        } else if ohm < 1e6 {
            Val::new(ohm * 1e-3, 3, "k\u{3a9}")
        } else {
            Val::new(ohm * 1e-6, 3, "M\u{3a9}")
        });
        Some(rd)
    }

    pub(super) fn cap_val(&self, c_uf: f32, ol: bool) -> Reading {
        let r = self.cap_disp.unwrap_or(self.range) as usize;
        let (v, dec, unit) = match r {
            // The 60 nF range (CAP_R_MIN): 3 decimals below 6 nF, as r0.
            1 if c_uf < 0.006 && !ol => (c_uf * 1000.0, 3, "nF"),
            0..=2 => (c_uf * 1000.0, 3 - r as u8, "nF"),
            // 6 / 60 mF in uF too (owner 2026-10-30: "1000 uF", not
            // "1 mF"): 4700 uF on 6 mF, 47000 uF on 60 mF (10 uF steps).
            3..=5 => (c_uf, 6 - r as u8, "\u{b5}F"),
            _ => (c_uf, 0, "\u{b5}F"),
        };
        let dec = dec.min(3);
        self.reading(if ol { Val::ol(dec, unit) } else { Val::new(v, dec, unit) }, c_uf * 1e-6)
    }

    /// A ramp range's reading: provisional (grey, no statistics) until the
    /// range's first ramp result; before it `cap_c` is the last range's
    /// (or 0: MIN 0.0 after every step onto 600 uF, emulator).
    /// Write the ramp comparator's threshold class (1..3, R21).
    pub(super) fn cap_class_write(&mut self, class: u8) {
        self.ramp.class = class;
        // Comparator threshold by the REAL model byte (dmm_v2_6.h:164,326):
        // an HY3131 analog setting, not a counts limit, so not COUNTS_MODEL.
        let v = CAP_R21[class as usize - 1] - if self.model == 2 { 0 } else { 1 };
        hy::write(0x21, &[v]);
        // The comparator period from this class on (`cap_ctr`).
        self.cap_ct_b = 0;
        self.cap_ct_n = 0;
        cap_ctr_restart();
    }

    /// The discharge before a ramp range: dashes, and the node voltage in
    /// the aux row (`CAP_DIS_UNIT`; `CAP_CHG_UNIT` at the AD1 clamp). The node's scale is the ramp
    /// row's (INFERRED: the discharge row's AD1 input is not traced).
    pub(super) fn cap_discharge_val(&self, v_mv: f32, now: u64) -> Reading {
        let mut rd = if self.cap_dis_fin {
            self.cap_ramp_val(self.cap_c, false)
        } else {
            let mut rd = if self.cap_cand > 0.0 { self.cap_ramp_val(self.cap_cand, false) } else { self.cap_dash() };
            rd.prov = true;
            rd
        };
        // At the AD1 clamp (the node above ~1.2 V, device 1bc12c03: 4.7 s
        // from 3 V): ">1.2 V" (`ui::cap_discharge_label`).
        let _ = now;
        let chg = v_mv.abs() >= CAP_DIS_HI_MV;
        let unit = if chg { CAP_CHG_UNIT } else { CAP_DIS_UNIT };
        rd.aux2 = Some(Val::new(v_mv * 1e-3, 2, unit));
        rd
    }

    /// The full-poll dV: the second largest of the last CAP_DVH polls' (a
    /// turn only makes a poll's dV smaller; one noisy poll is not it).
    pub(super) fn cap_dv_ref(&self) -> f32 {
        let n = (self.cap_dvh_n as usize).min(CAP_DVH);
        let mut b = self.cap_dvh;
        sort_f32(&mut b[..n]);
        b[n.saturating_sub(2)]
    }

    /// A value from the 50 ms fit (`CapSeg`): final ones set the value (not
    /// over the range, not far off a final one: the poll's rules step the
    /// range or start again); before the first final the running ones are
    /// the grey value (near the discharge's estimate, `CAP_DIS_AGREE`).
    pub(super) fn cap_seg_use(&mut self, c: f32, fin: bool, lim: f32, ov: f32) -> Option<Reading> {
        if fin {
            let off = !self.ramp.first && !self.cap_dis_fin && (c - self.cap_c).abs() > CAP_SWAP * self.cap_c;
            if c / lim > ov || off {
                return None;
            }
            self.cap_c = c;
            self.cap_hops = 0;
            self.cap_dis_fin = false;
            self.cap_seg_ok = true;
            if self.ramp.first {
                self.ramp.first = false;
                self.cap_last = self.range;
                self.cap_dis_c = 0.0;
                self.cap_dis_chg = false;
            }
            return Some(self.cap_ramp_val(c, false));
        }
        if !self.ramp.first || c / lim > ov {
            return None;
        }
        if self.cap_dis_c > 0.0 && (c - self.cap_dis_c).abs() > CAP_DIS_AGREE * self.cap_dis_c {
            return None;
        }
        self.cap_cand = c;
        Some(self.cap_ramp_val(c, false))
    }

    /// The ramp's comparator frequency (kHz) from the counter, summed since
    /// the row / class began (ENCTR is on in the ramp rows: CTB counts the
    /// comparator periods, CTA the gate's 4.9 MHz ticks), restarted before
    /// CTA wraps.
    pub(super) fn cap_ctr(&mut self) -> (f32, u32) {
        let mut b = [0u8; 9];
        hy::read(0x15, &mut b);
        let (ctb, cta) = (u24(&b[3..6]), u24(&b[6..9]));
        let (acc, restart, khz, tb) = cap_ctr_rate((self.cap_ct_b, self.cap_ct_n), ctb, cta);
        if restart {
            (self.cap_ct_b, self.cap_ct_n) = acc;
            cap_ctr_restart();
            self.diag_ctr = self.diag_ctr.saturating_add(1);
        }
        (khz, tb)
    }

    /// No value yet: dashes, provisional.
    pub(super) fn cap_dash(&self) -> Reading {
        let mut rd = self.cap_val(f32::NAN, false);
        rd.prov = true;
        rd
    }

    pub(super) fn cap_ramp_val(&self, c_uf: f32, ol: bool) -> Reading {
        // An over-range in AUTO below 60 mF is a range step on its way
        // (device 37304252: a final "OL" after the grey 505 uF on 600 uF):
        // dashes; a final OL only on 60 mF or a manual range.
        if ol && !self.manual && self.range < 7 {
            return self.cap_dash();
        }
        let mut rd = self.cap_val(c_uf, ol);
        rd.prov = self.ramp.first && !ol;
        rd
    }

    /// The discharge's mode `m` on the discharge row (R31, index 0x11 of
    /// CFG_F13_DISCHARGE).
    pub(super) fn cap_dis_set(&mut self, m: u8) {
        let r31 = CFG_F13_DISCHARGE[0x11];
        hy::write(0x31, &[if m == 1 { (r31 & 0xF0) | cap_disref() as u8 } else { r31 }]);
        self.cap_dis_on = m;
        // The slope estimate (mode 0 only) from a new anchor.
        self.cap_dis_pv = 0.0;
    }

    pub(super) fn cap_set_range(&mut self, clk: &mut Clock, r: i8) {
        let now = clk.now_ms();
        let ramp_on = self.range >= 5 && !self.ramp.discharging && self.cap_dbg[0].abs() < CAP_SHORT_MV;
        self.range = r;
        self.cap_pre = false;
        self.cap_dis_on = 0;
        if r >= 5 && ramp_on {
            // From one ramp range to another with the node still near 0 V
            // (~1 s of ramp on 600 uF leaves 4 mV on 1 mF): the ramp goes
            // on at the new current, no second discharge (device: 0.5 s
            // per step).
            self.write_config(clk);
            // The comparator counter from this row on (`cap_ctr`; the class
            // write that restarts it comes with the next poll).
            cap_ctr_restart();
            self.ramp.prev_t = now;
            self.ramp.prev_v = self.cap_dbg[0];
            self.ramp.n = 0;
            self.ramp.med_i = 0;
            self.ramp.class = 0;
            self.ramp.cmp = None;
            self.ramp.first = true;
            self.cap_row_new = true;
            self.deadline = now + CAP_SEG_MS;
        } else if r >= 5 {
            // Discharge first, then start the ramp when |V| < 30 mV.
            self.cap_dis_v0 = f32::NAN;
            self.cap_dis_last = 0.0;
            self.cap_pre_done = false;
            self.cap_dis_low = 0;
            self.cap_dis_chg = false;
            self.cap_stall_t = 0;
            self.cap_dis_res = false;
            hy::quiesce();
            hy::configure(&CFG_F13_DISCHARGE);
            self.ramp.discharging = true;
            self.ramp.n = 0;
            self.ramp.med_i = 0;
            self.ramp.class = 0;
            self.ramp.cmp = None;
            self.ramp.first = true;
            // The first sample 255 ms after the row write, then every
            // `cap_dis_ms` (a first sample at 50 ms ended the discharge at
            // once: 1 mF with absorption hunted 600 uF <-> 6 mF, emulator).
            self.deadline = now + 255;
        } else {
            self.write_config(clk);
            self.deadline = now + if r < 4 { 120 } else { 320 };
        }
        self.cap_cnt_up = 0;
        self.cap_cnt_dn = 0;
        self.cap_cnt_small = 0;
        self.cap_idle = 0;
        self.cap_over = 0;
        self.cap_cand = 0.0;
        self.cap_prev_raw = 0.0;
        self.cap_over_n = 0;
        self.cap_under = 0;
        self.cap_inst_n = 0;
        self.cap_pair = [None; 2];
        self.cap_ring_n = 0;
        self.cap_half_n = 0;
        self.cap_half_prev = 0;
        self.cap_first_v = 0.0;
        self.cap_ratio = [1.0; 2];
        self.cap_ratio_ok = false;
        self.cap_dis_t = now;
        self.cap_dis_pv = 0.0;
        self.cap_cand = 0.0;
        if r >= 5 && ramp_on {
            // A ramp range step: the discharge's estimate stays the grey
            // value.
            self.cap_cand = self.cap_dis_c;
        } else {
            self.cap_dis_c = 0.0;
        }
        if r < 5 {
            // The oscillator: from the start (open leads, another
            // capacitor), no grey value kept.
            self.cap_grey = 0.0;
            self.cap_dis_chg = false;
            self.cap_dis_res = false;
        }
        self.cap_chg_prev = 0.0;
        self.cap_agree = 0;
        self.cap_cls2 = false;
        self.cap_cls_min = 0;
        self.cap_dvh_n = 0;
        *self.cap_seg = CapSeg::new();
        self.cap_dis_fin = false;
        self.cap_seg_ok = false;
        self.cap_ct_b = 0;
        self.cap_ct_n = 0;
        self.cap_dis_e1 = 0.0;
        self.cap_vext_n = 0;
        self.cap_idle_flips = 0;
    }

    /// `poll_cap_in`, and once a grey value was shown, that value instead
    /// of dashes until a final one (owner 2026-10-30, device 1bc12c03:
    /// "~900, then --, then ~900 again, then orange": a range step / the
    /// discharge-to-ramp hand-over blanked it).
    pub(super) fn poll_cap(&mut self, clk: &mut Clock, now: u64) -> Option<Reading> {
        let mut rd = self.poll_cap_in(clk, now)?;
        if !rd.prov {
            self.cap_grey = 0.0;
        } else if rd.si.is_finite() && rd.si > 0.0 && !rd.main.ol {
            self.cap_grey = rd.si * 1e6;
        } else if self.cap_grey > 0.0 {
            let aux2 = rd.aux2;
            rd = self.cap_val(self.cap_grey, false);
            rd.prov = true;
            rd.aux2 = aux2;
        }
        Some(rd)
    }

    pub(super) fn poll_cap_in(&mut self, clk: &mut Clock, now: u64) -> Option<Reading> {
        let r = self.range.max(0) as usize;
        let (f_dec, ov) = (self.factor(), self.over());
        let lim = f_dec * CAP_DEC[r];
        if r < 5 {
            let (f, _) = self.read_counters(0x50);
            self.deadline = now + 420;
            if r == 4 {
                // 60 uF: its 0.1 Hz window let every gate through (~5 uF:
                // 4.77 .. 4.97 uF, device bc205357): a quarter of each gate
                // within 3 %, a jump at once.
                ema((0.03 * self.f_cap).fmax(CAP_WIN[r]), 0.25, f, &mut self.f_cap);
            } else {
                ema(CAP_WIN[r], 0.05, f, &mut self.f_cap);
            }
            self.cap_over = self.cap_over.saturating_add(1);
            let fk = self.f_cap.fmax(1e-9);
            // Negative results are clamped to 0 as in the stock (m+0x18 == 0).
            let c = (cal(0x170 + 4 * r as u32, 1.0) * 0.72135 / (CAP_K[r] * fk) - cal(0x190, 0.0)).fclamp(0.0, 1.06 * lim);
            self.cap_dbg[5] = c;
            let ol = c / lim > ov;
            if self.manual && self.cap_disp.is_some_and(|d| d > r as i8) && ol {
                // A manual ramp range measured here: back up a row.
                self.cap_set_range(clk, r as i8 + 1);
                return Some(self.cap_dash());
            }
            if !self.manual {
                // Straight to the range that fits (owner 2026-10-30: a rough
                // value fast, the range from it, then refine), not one range
                // per poll: the smallest oscillator range whose 0.9 x full
                // scale holds the estimate, the ramp from 600 uF.
                let fit = |cu: f32| {
                    let mut t = CAP_R_MIN as usize;
                    while t < 5 && cu > 0.9 * f_dec * CAP_DEC[t] {
                        t += 1;
                    }
                    t as i8
                };
                if r as i8 > CAP_R_MIN && c < CAP_OSC_DOWN * lim {
                    // Under the range for 2 polls: down to the fitting one
                    // (was: back to 60 nF only above 2 kHz, then up range
                    // by range).
                    self.cap_cnt_small += 1;
                    if self.cap_cnt_small >= 2 {
                        self.cap_set_range(clk, fit(c).min(r as i8 - 1));
                        return None;
                    }
                } else {
                    self.cap_cnt_small = 0;
                }
                // (Below 60 uF not on the first gate with no count: it spans
                // the switch; ~5 uF hunted 60 uF -> 6 uF -> 60 uF on it.)
                if c > ov * lim && (r == 4 || f > 0.0 || self.cap_over >= 2) {
                    // This poll's own count (the average is the last
                    // range's): no oscillation in the gate at all (a large C
                    // on a small range) goes to 60 uF, the oscillator's top.
                    let est = if f > 0.0 { cal(0x170 + 4 * r as u32, 1.0) * 0.72135 / (CAP_K[r] * f) - cal(0x190, 0.0) } else { f32::INFINITY };
                    // None at all on 60 uF: 6 mF (a 600 uF step on the way
                    // cost ~0.5 s for ~1 mF; a smaller one steps down from
                    // there).
                    let t = if est.is_finite() { fit(est) } else if r == 4 { 6 } else { 4 };
                    self.cap_set_range(clk, t.max(r as i8 + 1));
                    return Some(self.cap_dash());
                }
                if c > ov * lim {
                    // (Over, the step waits a gate: dashes, not a final OL.)
                    return Some(self.cap_dash());
                }
            }
            if !ol {
                self.cap_c = c;
                self.cap_last = r as i8;
            }
            return Some(self.cap_val(self.cap_c, ol));
        }

        // r5..r7: constant-current ramp on AD1.
        if self.cap_pre {
            // The second conversion of the DC V row (the first may span the
            // switch).
            let code = self.ad1()?;
            self.cap_pre_n += 1;
            let v0 = code as f32 * K_ACV[1] * (1.25 / 0.9) / AD1_DIV;
            // Two conversions in a row that agree, the first left out (it may
            // span the switch); at most 8 (device 4c31e6da: -37.1 V read for
            // a ~1.2 V capacitor, the slow discharge chosen; INFERRED: the
            // row not settled).
            let same = (v0 - self.cap_pre_v).abs() <= 0.05 * v0.abs() + 0.05;
            self.cap_pre_v = v0;
            if self.cap_pre_n < 3 || (!same && self.cap_pre_n < 8) {
                return None;
            }
            self.cap_pre = false;
            self.cap_dis_v0 = v0;
            hy::quiesce();
            relay_pa(clk, 1);
            self.pa_now = Some(1);
            hy::configure(&CFG_F13_DISCHARGE);
            let m = if v0.abs() <= CAP_DIS_SAFE_V { cap_dismode() as u8 } else { 0 };
            self.cap_dis_set(m);
            self.cap_dis_last = 0.0;
            self.cap_dis_low = 0;
            // The row settles before its first sample.
            self.deadline = now + 255;
            return Some(self.cap_discharge_val(v0 * 1000.0, now));
        }
        let ad1 = self.ad1()?;
        let v_mv = ad1 as f32 * 1000.0 * 1.25 / 0.9 / AD1_DIV;
        if self.ramp.discharging {
            self.cap_dbg[0] = v_mv;
            // A rough C from the discharge (owner 2026-10-30): it runs at a
            // constant current (device c4aea8d0, ~0.996 mF pre-charged:
            // -98.4 mV per 255 ms poll from 1185 to 42 mV, a straight line;
            // an RC fit read it 2 .. 5x off; c4aea8d0 from ~3 V: 0.381 V/s,
            // the clamped part at the same rate), so C = I / (dV / dt) from
            // the first sample below the AD1 clamp to this one (a longer
            // baseline with each sample), above CAP_DIS_LO_MV; grey only.
            // I: DBG:CAP:IDIS (INFERRED, one capacitor).
            let a = v_mv.abs();
            if a >= CAP_DIS_HI_MV {
                // At the clamp: the slope's anchor from below it again (device
                // 4c31e6da, ~1 mF charged: one ~0.2 V sample right after the
                // DC V read, then 5 s at the clamp, read 22.9 mF and took
                // the range to 60 mF).
                self.cap_dis_pv = 0.0;
                self.cap_dis_chg = true;
                if cap_dismode() != 0 && !self.cap_pre_done {
                    // Charged: its voltage first, on the DC V 60 V row
                    // through the 10 M divider (relay to DC V and back),
                    // then the faster discharge if it is within
                    // CAP_DIS_SAFE_V.
                    self.cap_pre_done = true;
                    hy::quiesce();
                    relay_pa(clk, 0);
                    self.pa_now = Some(0);
                    hy::configure(&CFG_F1[1]);
                    self.cap_pre = true;
                    self.cap_pre_n = 0;
                    self.deadline = now + 120;
                    return Some(self.cap_discharge_val(v_mv, now));
                }
            }
            if self.cap_dis_on != 0 {
                // Back to the stock row when the node rises (below the
                // clamp) or after CAP_DIS_EXP_MS.
                let rising = a < CAP_DIS_HI_MV && self.cap_dis_last > 0.0 && a > self.cap_dis_last + 20.0;
                if rising || now.saturating_sub(self.cap_dis_t) > CAP_DIS_EXP_MS {
                    self.cap_dis_abort = self.cap_dis_abort.wrapping_add(1);
                    self.cap_dis_set(0);
                }
            }
            self.cap_dis_last = a;
            if a > CAP_DIS_LO_MV && a < CAP_DIS_HI_MV {
                if self.cap_dis_pv == 0.0 {
                    if a >= CAP_DIS_ANCHOR_MV {
                        self.cap_dis_pv = a;
                        self.cap_dis_pt = now;
                        self.cap_dis_ls = [1.0, 0.0, a, 0.0, 0.0];
                        self.cap_dis_e1 = 0.0;
                    }
                } else if self.cap_dis_pv - a >= CAP_DIS_SPAN_MV && now > self.cap_dis_pt {
                    let slope = (self.cap_dis_pv - a) / (now - self.cap_dis_pt) as f32; // mV / ms = V / s
                    let i = if self.cap_dis_on == 1 { CAP_IDIS_REF[cap_disref() as usize - 2] } else { cap_idis() as f32 };
                    let cest = i / slope; // uA / (V / s) = uF
                    if cest.is_finite() && cest > 0.0 {
                        self.cap_cand = cest;
                        let b = now - self.cap_dis_pt;
                        if b >= CAP_DIS_BASE_MS {
                            self.cap_dis_c = cest;
                        }
                        // Final from the discharge (audit 2026-10-31: device
                        // r2-ch, ~1 mF from 2.9 V, 1017 .. 1064 uF here, the
                        // ramp after it +22 % from absorption): the estimates
                        // over CAP_DIS_FIN_MS and twice that agree. The ramp's
                        // own final replaces it (`cap_seg`).
                        // The fit's C (the two-point one above read +-3 % per
                        // sample on the device).
                        let tb = b as f32;
                        let l = &mut self.cap_dis_ls;
                        l[0] += 1.0;
                        l[1] += tb;
                        l[2] += a;
                        l[3] += tb * tb;
                        l[4] += tb * a;
                        let den = l[0] * l[3] - l[1] * l[1];
                        let sl = if den > 0.0 { (l[1] * l[2] - l[0] * l[4]) / den } else { 0.0 };
                        let cfit = if sl > 0.0 { i / sl } else { 0.0 };
                        if self.ramp.first && !self.cap_dis_fin && cfit > 0.0 {
                            let cest = cfit;
                            let step = b >= CAP_DIS_FIN_MS && (self.cap_dis_e1 == 0.0 || now >= self.cap_dis_et + CAP_DIS_FIN_STEP_MS);
                            let agree = self.cap_dis_e1 > 0.0 && (cest - self.cap_dis_e1).abs() <= CAP_DIS_FIN_AGREE * cest;
                            if step && !agree {
                                self.cap_dis_e1 = cest;
                                self.cap_dis_et = now;
                            } else if step {
                                if !self.manual {
                                    let mut t = 5;
                                    while t < 7 && cest > 0.9 * f_dec * CAP_DEC[t] {
                                        t += 1;
                                    }
                                    if t as i8 > self.range {
                                        self.range = t as i8;
                                    }
                                }
                                let lim_t = f_dec * CAP_DEC[self.range.max(0) as usize];
                                if cest / lim_t <= ov {
                                    self.cap_c = cest;
                                    self.cap_dis_fin = true;
                                    self.ramp.first = false;
                                    self.cap_last = self.range;
                                    self.cap_hops = 0;
                                }
                            }
                        }
                    }
                }
            }
            // The end: two samples in a row below cap_dis_end (one may be
            // the last row's).
            self.cap_dis_low = if a < cap_dis_end() as f32 { self.cap_dis_low.saturating_add(1) } else { 0 };
            let mut stalled = false;
            if a < CAP_STALL_MV {
                if self.cap_stall_t == 0 || self.cap_stall_v - a >= CAP_STALL_DV_MV {
                    self.cap_stall_v = a;
                    self.cap_stall_t = now;
                } else if now - self.cap_stall_t >= CAP_STALL_MS {
                    stalled = true;
                }
            } else {
                self.cap_stall_t = 0;
            }
            if self.cap_dis_low >= 2 || stalled || now.saturating_sub(self.cap_dis_t) > CAP_DIS_MAX_MS {
                self.cap_dis_res = stalled && self.cap_dis_low == 0;
                self.ramp.discharging = false;
                self.cap_dis_on = 0;
                if !self.manual && self.cap_dis_c > 0.0 {
                    // The ramp range from the discharge's estimate (the
                    // smallest whose 0.9 x full scale holds it), up only:
                    // down is the ramp's own rule.
                    let mut t = 5;
                    while t < 7 && self.cap_dis_c > 0.9 * f_dec * CAP_DEC[t] {
                        t += 1;
                    }
                    if t as i8 > self.range {
                        self.range = t as i8;
                    }
                }
                self.write_config(clk);
                self.cap_row_new = true;
                if cap_class() != CAP_CLASS_STOCK {
                    let k = if cap_class() == 0 { CAP_CLASS_FAST } else { cap_class() };
                    self.cap_class_write(k);
                }
                self.ramp.prev_t = now;
                self.ramp.prev_v = v_mv;
                *self.cap_seg = CapSeg::new();
            }
            self.deadline = now + if self.ramp.discharging { cap_dis_ms() as u64 } else { CAP_SEG_MS };
            return Some(self.cap_discharge_val(v_mv, now));
        }
        // Every 50 ms sample to the half ramps' fit; the poll's rules below
        // every CAP_POLL_MS.
        // A ramp too fast for the 50 ms samples (the comparator's counter:
        // ~5 uF on 6 mF turned 50 times a second and its samples aliased
        // into 1.2 .. 5.4 mF, on 600 uF 7 times a second into 190 .. 240
        // uF; device bc205357): the row below, in AUTO as the range, on a
        // manual range for the value only (shown in that range's units).
        let (cf, cn) = self.cap_ctr();
        if cn >= 3 && cf > CAP_FAST_KHZ {
            if self.manual && self.cap_disp.is_none() {
                self.cap_disp = Some(self.range);
            }
            self.cap_set_range(clk, r as i8 - 1);
            return Some(self.cap_dash());
        }
        let seg = {
            let k = cal(0x170 + 4 * r as u32, 1.0) * CAP_K[r];
            let ev = self.cap_seg.add(now, v_mv, k);
            self.cap_dbg[5] = self.cap_seg.last;
            self.cap_dbg[0] = v_mv;
            ev.and_then(|(c, fin)| self.cap_seg_use(c, fin, lim, ov))
        };
        // On 6 mF (the oscillator's 60 uF went straight there) a half ramp
        // under 600 uF: down to it at once, the ramp going on (emulator:
        // 470 uF waited ~8 s for the poll's rule).
        if r == 6 && self.cap_seg.done && self.ramp.first && !self.manual && self.cap_seg.last.abs() < 0.9 * f_dec * CAP_DEC[5] {
            self.cap_set_range(clk, 5);
            return Some(self.cap_dash());
        }
        if now.saturating_sub(self.ramp.prev_t) < CAP_POLL_MS {
            self.deadline = now + CAP_SEG_MS;
            return seg;
        }
        let dv = (self.ramp.prev_v - v_mv).abs();
        let dt = now.saturating_sub(self.ramp.prev_t) as f32;
        self.ramp.prev_v = v_mv;
        self.ramp.prev_t = now;
        self.deadline = now + CAP_SEG_MS;
        self.cap_dbg[0] = v_mv;
        self.cap_dbg[1] = dv;
        self.cap_dbg[2] = dt;
        // No ramp (#74): open leads hold the node at its clamp, a short at
        // 0 V, so dV is 0 (emulator) or noise (device: "0L mF" / "0.0 mF"
        // stayed for good, as nothing below ran). A capacitor in range
        // moves >= ~1.7 mV per poll (full scale: I / C x 255 ms); 0.05 mV
        // is a capacitor ~30x over the range.
        if dv < CAP_DV_MIN {
            self.cap_idle = self.cap_idle.saturating_add(1);
            // The comparator across these polls: a short never reaches its
            // threshold (no turn); a capacitor far too small for this
            // range's current turns many times a poll, sampled at random
            // (100 nF after 1 mF on 60 mF stayed "a short", OL, emulator;
            // INFERRED to be the same on the device).
            let cmp = hy::read1(0x14) & 0x40 != 0;
            if self.ramp.cmp.is_some_and(|p| p != cmp) {
                self.cap_idle_flips = self.cap_idle_flips.saturating_add(1);
            }
            self.ramp.cmp = Some(cmp);
            if self.cap_idle < CAP_IDLE_N || self.manual {
                // (No value yet: dashes, not a grey 0.)
                if self.cap_c <= 0.0 && self.ramp.first {
                    return Some(self.cap_dash());
                }
                return Some(self.cap_ramp_val(self.cap_c, self.cap_idle >= CAP_IDLE_N));
            }
            self.cap_c = 0.0;
            // A resistor on the leads (device 138d145f: 50 ohm held the
            // node at ~34 mV, the discharge stalled there, then the ramp
            // range cycled 600 uF -> 60 uF -> 60 nF -> 600 uF): a short too.
            if self.cap_dis_res || (v_mv.abs() < CAP_SHORT_MV && self.cap_idle_flips < 2) {
                // Near 0 V: a capacitor too large for this range's current
                // (47 mF on 600 uF moves 0.02 mV per poll) or a short: the
                // next range up; on 60 mF a short, OL, looked at again
                // every poll (open leads or a capacitor in its place go on
                // from there).
                if r < 7 {
                    self.cap_set_range(clk, r as i8 + 1);
                }
                return Some(if r < 7 { self.cap_dash() } else { self.cap_val(0.0, true) });
            }
            // Open leads, or a capacitor far below the range (the
            // comparator turning): the oscillator's smallest range, which
            // steps up by itself.
            self.cap_set_range(clk, CAP_R_MIN);
            return Some(self.cap_dash());
        }
        self.cap_idle = 0;
        self.cap_idle_flips = 0;
        // A part of a poll's dV (a comparator turn in it, `CAP_PART`): not
        // a slope sample. Its reference, the full-poll dV, from every poll
        // (rejected ones too: a larger capacitor's smaller dV takes over
        // within CAP_DVH polls); the row's first poll is the last row's.
        let part = !self.cap_row_new && self.cap_dvh_n >= 3 && dv < CAP_PART * self.cap_dv_ref();
        if !self.cap_row_new {
            self.cap_dvh[self.cap_dvh_n as usize % CAP_DVH] = dv;
            self.cap_dvh_n = ring_inc(self.cap_dvh_n);
            // The ramp's V extremes in this half ramp.
            let e = &mut self.cap_vext;
            if self.cap_vext_n == 0 {
                e[0] = v_mv;
                e[1] = v_mv;
                self.cap_vext_n = 1;
            }
            e[0] = e[0].fmax(v_mv);
            e[1] = e[1].fmin(v_mv);
        }
        if !part || self.ramp.med_i == 0 {
            if self.ramp.med_i == 0 {
                self.ramp.med = [dv; 5];
            } else {
                self.ramp.med[self.ramp.med_i % 5] = dv;
            }
            self.ramp.med_i += 1;
        }
        let mut s = self.ramp.med;
        sort_f32(&mut s);
        let dvm = s[2];
        let stock = if dvm < 2.5 {
            1
        } else if dvm < 9.0 {
            2
        } else {
            3
        };
        let class = match cap_class() {
            CAP_CLASS_STOCK => stock,
            0 => (if self.cap_cls2 { CAP_CLASS_AUTO } else { CAP_CLASS_FAST }).max(self.cap_cls_min),
            k => k,
        };
        if class != self.ramp.class {
            self.cap_class_write(class);
            if cap_class() == CAP_CLASS_STOCK {
                // The stock's choice from the slope: this poll is no slope
                // sample (kept, it showed a grey 558 uF for ~1 mF on the
                // device, 40c25e2b).
                self.ramp.med_i = 0;
                self.deadline = now + 255;
                return Some(self.cap_dash());
            }
        }
        let craw = cal(0x170 + 4 * r as u32, 1.0) * CAP_K[r] * dt / dvm;
        let c = craw.fclamp(0.0, 1.06 * lim);
        self.cap_dbg[3] = dvm;
        self.cap_dbg[4] = c;
        if self.ramp.n < 35 && !part {
            self.ramp.buf[self.ramp.n] = c;
            self.ramp.n += 1;
        }
        // This poll's own slope (not the running median of 5 dV, which
        // repeats the range's first sample for its first polls: a falling
        // slope looked steady, and an odd first sample after a range change
        // gave 3 "agreeing" first values 8 % high, emulator).
        let craw_i = cal(0x170 + 4 * r as u32, 1.0) * CAP_K[r] * dt / dv;
        let cinst = craw_i.fclamp(0.0, 1.06 * lim);
        let row_new = core::mem::take(&mut self.cap_row_new);
        if !row_new {
            self.cap_inst[self.cap_inst_n as usize % 3] = cinst;
            self.cap_inst_n = ring_inc(self.cap_inst_n);
        }
        // The range from the slope (device: 1 mF took 7.5 s on 600 uF,
        // waiting for 5 over-range results of the full ramp): one poll
        // clearly over (CAP_JUMP), or CAP_EARLY_N steady slope samples in a
        // row over the range: up. Right after the discharge an
        // electrolytic's slope reads it high (dielectric absorption; device
        // 832f89a4: ~1 mF went to 60 mF and read 1.52 mF there): the jump's
        // target allows for it (CAP_JUMP_DA), the next range's current
        // re-checks.
        // The comparator through this poll (a turn: the poll's dV is part
        // up, part down).
        let cmp = hy::read1(0x14) & 0x40 != 0;
        let flip = self.ramp.cmp.map(|p| p != cmp).unwrap_or(false);
        self.ramp.cmp = Some(cmp);
        if self.ramp.first && !self.manual && !part {
            // Clearly over the range in this poll's own slope (not the
            // range's first sample, not across a turn; 600 uF only, from
            // its CAP_JUMPN-th poll): up at once, by as
            // many ranges as the slope says (CAP_JUMP_DA: not past the
            // range an absorption's high reading would pick).
            if r == 5 && !row_new && !flip && self.cap_inst_n as u32 >= cap_jumpn() && craw_i > CAP_JUMP * lim {
                let est = craw_i / CAP_JUMP_DA;
                let mut t = r + 1;
                while t < 7 && est > 0.9 * f_dec * CAP_DEC[t] {
                    t += 1;
                }
                self.cap_hops += 1;
                self.cap_set_range(clk, t as i8);
                return Some(self.cap_dash());
            }
            // Counted only while the slope holds still (CAP_STEADY from the
            // poll before): the absorption's early slope falls for ~1 s.
            // Falling (the absorption) blocks; noise up or down by less
            // does not. Over the range for CAP_OVER_MAX polls steps anyway.
            let steady = self.cap_prev_raw > 0.0 && craw_i >= (1.0 - CAP_STEADY) * self.cap_prev_raw;
            self.cap_prev_raw = craw_i;
            self.cap_over = if craw_i > ov * lim && craw > ov * lim && steady { self.cap_over.saturating_add(1) } else { 0 };
            self.cap_over_n = if craw > ov * lim { self.cap_over_n.saturating_add(1) } else { 0 };
            // Up and down between two ramp ranges without a value (the
            // emulator's open leads after a short: 6 <-> 60 mF every ~2 s):
            // nothing measurable, the oscillator's smallest range.
            // On 60 mF over the range for CAP_OVER_MAX polls without a value:
            // above 60 mF, or a ramp far too fast for 400 uA (100 nF after
            // 1 mF stayed OL on 60 mF, emulator): from 60 nF again.
            if self.cap_hops >= CAP_HOPS_MAX || (r == 7 && self.cap_over_n >= CAP_OVER_MAX) {
                self.cap_hops = 0;
                self.cap_set_range(clk, CAP_R_MIN);
                return Some(self.cap_dash());
            }
            if r < 7 && (self.cap_over as usize >= CAP_EARLY_N || self.cap_over_n >= CAP_OVER_MAX) {
                self.cap_hops += 1;
                self.cap_set_range(clk, r as i8 + 1);
                return Some(self.cap_dash());
            }
            // Under the range (AUTO started on the last value's range, a
            // smaller capacitor now: 470 uF after 47 mF stayed grey on 60
            // mF): one range down. The absorption reads high, not low.
            let dn = if r == 5 { CAP_R5_DOWN * lim } else { 0.1 * lim / ov };
            self.cap_under = if craw < dn { self.cap_under.saturating_add(1) } else { 0 };
            if self.cap_under as usize >= CAP_EARLY_N {
                self.cap_hops += 1;
                self.cap_set_range(clk, r as i8 - 1);
                return Some(self.cap_dash());
            }
        }
        // Before the first value: the grey candidate, the median of the
        // last 3 polls' own slopes (the range's first sample left out: a
        // range change's step), shown from CAP_FIRST_N samples on.
        let early = false;
        // Every poll's own slope C with its direction (the comparator state
        // through the poll); not across a turn (a part of the poll each way:
        // 6.07 mV of 10.5 on the device).
        if !flip && !row_new && !part {
            let i = self.cap_ring_n as usize % CAP_RING;
            self.cap_ring[i] = cinst;
            if cmp { self.cap_ring_up |= 1 << i } else { self.cap_ring_up &= !(1 << i) }
            self.cap_ring_n = ring_inc(self.cap_ring_n);
            // The last two half ramps' polls, for the first value.
            let k = self.cap_half_n as usize;
            if k < CAP_HALF_MAX {
                self.cap_half[k] = cinst;
                if cmp { self.cap_half_up |= 1 << k } else { self.cap_half_up &= !(1 << k) }
                self.cap_half_n += 1;
            }
        }
        // A result per half ramp (a comparator flip), or after CAP_LONG_N
        // polls of one long ramp (was 35, a single sample: 4.7 mF on 6 mF
        // gave one value per 9 s).
        let fresh = flip || self.ramp.n >= CAP_LONG_N;
        if flip && !row_new {
            // Adaptive class: the full-poll dV against the ramp's swing over
            // the last two half ramps (the V samples miss the turns by up to
            // a poll's dV each side: a clean class-1 1 mF on 6 mF read 40 ..
            // 60 mV of swing for 10.5 mV per poll).
            let e = self.cap_vext;
            let widen = self.cap_vext_n >= 2 && cap_class() == 0 && self.ramp.class < 3 && self.cap_dvh_n >= 3 && {
                let span = e[0].fmax(e[2]) - e[1].fmin(e[3]);
                self.cap_dv_ref() >= CAP_WIDEN * span
            };
            self.cap_vext = [v_mv, v_mv, e[0], e[1]];
            self.cap_vext_n = 2;
            if widen {
                // The next poll writes the class. The polls' own slopes do
                // not depend on it (the turns' partial polls are left out):
                // the ring, the pairs and the ratio stay (a restart cost
                // ~2 s per step on the device, 4b79378d).
                self.cap_cls_min = self.ramp.class + 1;
                self.cap_vext_n = 0;
            }
        }
        if fresh {
            let n = self.ramp.n;
            let mean = if n > 4 {
                let mut b = self.ramp.buf;
                sort_f32(&mut b[..n]);
                b[2..n - 2].iter().sum::<f32>() / (n - 4) as f32
            } else {
                c
            };
            if !self.ramp.first && !early && !self.manual && !self.cap_dis_fin && r > 5 && (mean - self.cap_c).abs() > CAP_SWAP * self.cap_c {
                // Another capacitor on the leads: a ramp too fast for this
                // range's current aliases into a plausible value (emulator:
                // 470 uF after 47 mF read 23 mF on 60 mF for good). From
                // 600 uF again: the slope picks the range (`CAP_EARLY_N`).
                self.cap_set_range(clk, 5);
                return Some(self.cap_dash());
            }
            // The ramp runs up and down between the comparator thresholds,
            // and the two directions read differently (device 40c25e2b, ~1
            // mF: 1227 / 974 / 1044 / 982 uF in turn): every value is the
            // mean of the last up and the last down result (the comparator
            // state through the half ramp tells which; a long ramp's
            // CAP_LONG_N results are one direction, two of them averaged
            // kept the bias: 1.158 mF spikes in the emulator). The first
            // value waits for both.
            let up = if flip { !cmp } else { cmp };
            // Only a result of more than 4 polls (a trimmed mean): a short
            // rest after a long ramp's CAP_LONG_N result moved the ratio by
            // 3 % for one half ramp (emulator).
            if n > 4 {
                self.cap_pair[up as usize] = Some(mean);
            }
            let pair = match self.cap_pair {
                [Some(a), Some(b)] => Some(0.5 * (a + b)),
                _ => None,
            };
            if let (Some(p), [Some(d), Some(u)]) = (pair, self.cap_pair) {
                // The two directions' share of their mean: the per-poll
                // values below are corrected with it (device 2b46e895, ~1
                // mF: up 1008 .. 1016, down 991 .. 1007 uF per poll).
                if d > 0.0 && u > 0.0 {
                    // Within CAP_RATIO_MAX: the device's two directions differ by ~1 %;
                    // a pair across a drift (an electrolytic's absorption, emulator:
                    // 5.31 then 4.36 mF for 4.7 mF) is not that.
                    self.cap_ratio = [(p / d).fclamp(1.0 - CAP_RATIO_MAX, 1.0 + CAP_RATIO_MAX), (p / u).fclamp(1.0 - CAP_RATIO_MAX, 1.0 + CAP_RATIO_MAX)];
                    if !self.cap_ratio_ok && self.ramp.first {
                        // The first value: the median of every poll of the
                        // two half ramps just finished (one up, one down),
                        // each corrected for its direction, not the last 6
                        // (device 37304252: first values 1007.5 / 966.3 uF
                        // for ~1 mF in two runs).
                        let n = self.cap_half_n as usize;
                        let mut b = [0.0f32; CAP_HALF_MAX];
                        for i in 0..n {
                            b[i] = self.cap_half[i] * self.cap_ratio[(self.cap_half_up >> i & 1) as usize];
                        }
                        if n >= 3 {
                            sort_f32(&mut b[..n]);
                            self.cap_first_v = if n % 2 == 1 { b[n / 2] } else { 0.5 * (b[n / 2 - 1] + b[n / 2]) };
                        }
                    }
                    self.cap_ratio_ok = true;
                }
            }
            // Keep only the half ramp just finished.
            let n = self.cap_half_n as usize;
            let keep = n.saturating_sub(self.cap_half_prev as usize);
            for i in 0..keep {
                self.cap_half[i] = self.cap_half[n - keep + i];
            }
            self.cap_half_up >>= n - keep;
            self.cap_half_n = keep as u8;
            self.cap_half_prev = keep as u8;
            self.ramp.n = 0;
        }
        // The value every poll (owner 2026-10-30: a new value per ramp
        // result was every ~3 s): the median of the last CAP_RING polls'
        // own slopes, each corrected for its direction. Final once the
        // directions' ratio is known (a result each way), or after
        // CAP_NORATIO_N polls of one long ramp; grey before.
        let n = (self.cap_ring_n as usize).min(CAP_RING);
        if n >= 3 && !part {
            let mut b = [0.0f32; CAP_RING];
            for i in 0..n {
                let k = if self.cap_ratio_ok { self.cap_ratio[(self.cap_ring_up >> i & 1) as usize] } else { 1.0 };
                b[i] = self.cap_ring[i] * k;
            }
            sort_f32(&mut b[..n]);
            let v_ring = if n % 2 == 1 { b[n / 2] } else { 0.5 * (b[n / 2 - 1] + b[n / 2]) };
            let mut v = v_ring;
            if self.ramp.first && self.cap_first_v > 0.0 && !self.cap_dis_chg {
                v = self.cap_first_v;
            }
            // Or a full ring of polls both ways within CAP_RING_AGREE (half
            // ramps too short for a direction pair, > 4 polls each: device
            // 4c31e6da, ~1 mF on 6 mF, class 2 swung ~35 mV, 3 polls per half
            // ramp, polls 976 .. 992 uF, the final only with class 3 at 11 ..
            // 13 s); the two directions differ by ~1 % per poll.
            let full = ((1u16 << CAP_RING) - 1) as u8;
            let ups = self.cap_ring_up & full;
            let agree = n == CAP_RING && ups != 0 && ups != full && b[n - 2] - b[1] <= CAP_RING_AGREE * v_ring;
            let ready = self.cap_ratio_ok || agree || self.cap_ring_n as usize >= CAP_NORATIO_N;
            // After a charged capacitor's discharge: the first final value
            // once two results in a row agree (CAP_CHG_AGREE).
            let wait = ready && self.ramp.first && self.cap_dis_chg && {
                let ok = self.cap_chg_prev > 0.0 && (v_ring - self.cap_chg_prev).abs() <= CAP_CHG_AGREE * v_ring;
                self.cap_chg_prev = v_ring;
                !ok
            };
            if ready && !wait && !self.cap_dis_fin {
                // Adaptive class (owner 2026-10-30): CAP_CLASS_FAST for a fast
                // first value; once CAP_AGREE_N final values in a row agree
                // within 2 % (the same capacitor), CAP_CLASS_AUTO. The value
                // stays final; the directions' ratio is learned again.
                if !self.ramp.first && !self.manual && (v - self.cap_c).abs() > CAP_SWAP * self.cap_c {
                    // Another capacitor on the same range (a 470 uF after a
                    // 100 uF on 600 uF showed 290 .. 480 uF as final values,
                    // emulator): the range again from the start, class 1.
                    self.cap_swaps = self.cap_swaps.wrapping_add(1);
                    self.cap_set_range(clk, r as i8);
                    return Some(self.cap_dash());
                }
                if !self.ramp.first && (v - self.cap_c).abs() <= 0.02 * v {
                    self.cap_agree = self.cap_agree.saturating_add(1);
                } else {
                    self.cap_agree = 0;
                }
                if cap_class() == 0 && !self.cap_cls2 && self.cap_agree >= CAP_AGREE_N {
                    // The new threshold makes the polls around it partial
                    // ones: the ring starts over (the value stays as it is
                    // until 3 class-2 polls are in), the ratio is learned
                    // again (1 meanwhile: one class's ratio is not another's).
                    // Nothing to do when the class stays (CAP_CLASS_FAST ==
                    // CAP_CLASS_AUTO, or widened to it already).
                    self.cap_cls2 = true;
                    if CAP_CLASS_AUTO.max(self.cap_cls_min) != self.ramp.class {
                        self.cap_pair = [None; 2];
                        self.cap_ring_n = 0;
                        self.cap_ratio = [1.0; 2];
                        return Some(self.cap_ramp_val(self.cap_c, self.cap_c / lim > ov));
                    }
                }
                if !self.cap_seg_ok {
                    self.cap_c = v;
                }
                self.cap_hops = 0;
                if self.ramp.first {
                    self.ramp.first = false;
                    self.cap_last = r as i8;
                    self.cap_dis_c = 0.0;
                    self.cap_dis_chg = false;
                }
            } else if self.cap_dis_c <= 0.0 || (v - self.cap_dis_c).abs() <= CAP_DIS_AGREE * self.cap_dis_c {
                self.cap_cand = v;
            }
        }
        let cc = self.cap_c;
        let ol = cc / lim > ov;
        if self.manual && self.cap_disp.is_some_and(|d| d > r as i8) {
            // A manual range measured on this lower row: back up a row when
            // over it.
            self.cap_cnt_up = if craw > ov * lim { self.cap_cnt_up + 1 } else { 0 };
            if self.cap_cnt_up >= 3 {
                self.cap_set_range(clk, r as i8 + 1);
                return Some(self.cap_dash());
            }
        }
        // The steps below look at this range's own values only (before its
        // first one the slope's jump above decides).
        if !self.manual && !self.ramp.first {
            if cc > ov * lim {
                // On 60 mF: above 60 mF, or another, small capacitor whose
                // ramp is far too fast for 400 uA (100 nF after 10 mF stayed
                // OL there, emulator): from 60 nF again after CAP_OVER_MAX.
                self.cap_cnt_up += 1;
                if r < 7 && self.cap_cnt_up >= 5 {
                    self.cap_set_range(clk, r as i8 + 1);
                } else if r == 7 && self.cap_cnt_up >= CAP_OVER_MAX {
                    self.cap_set_range(clk, CAP_R_MIN);
                }
            } else if r >= 5 && cc < if r == 5 { CAP_R5_DOWN * lim } else { 0.1 * lim / ov } {
                // r5 steps down too, to the oscillator's 60 uF range (r4,
                // which falls to r0 on a small C): without it a small
                // capacitor after a large one stayed on 600 uF, read from
                // the ramp (emulator: 100 nF read 3 .. 44 uF, final).
                // r5 below 42 uF (`CAP_R5_DOWN`), not 58 uF: r4 steps up
                // above 61.8 uF, so a 50 .. 60 uF capacitor's noise would
                // hunt between the two.
                // Only from this range's first value on (the `ramp.first`
                // gate above): before it `cap_c` is the last range's (1 mF
                // hunted 600 uF <-> 6 mF on it after the slope's jump).
                self.cap_cnt_dn += 1;
                if self.cap_cnt_dn >= 3 {
                    self.cap_set_range(clk, r as i8 - 1);
                }
            } else {
                self.cap_cnt_up = 0;
                self.cap_cnt_dn = 0;
            }
        }
        // Before the range's first value: the slope's candidate, grey;
        // dashes until there is one.
        if self.ramp.first {
            if self.cap_cand <= 0.0 {
                return Some(self.cap_dash());
            }
            let g = self.cap_cand;
            return Some(self.cap_ramp_val(g, g / lim > ov));
        }
        Some(self.cap_ramp_val(cc, ol))
    }
}
