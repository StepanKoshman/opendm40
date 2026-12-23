//! Volts and amperes (dmm.rs `Dmm`): DC, AC, AC+DC and the burden voltage.

use crate::num::F32Ops;
use super::*;

impl Dmm {
    /// AC V 6 V, every AC part `ac` (V): AC mV clipped on this input
    /// (`mv_clip`), so no step down into it. The reference is the AC part
    /// MV_CLIP_SETTLE_MS after the row write; a later one more than 10 % + 2 mV
    /// off it releases the hold (the input changed: a square switched off,
    /// another signal).
    #[inline(never)]
    pub(super) fn mv_clip_holds(&mut self, now: u64, ac: f32) -> bool {
        if self.mv_clip < 0.0 {
            if now >= self.row_t + MV_CLIP_SETTLE_MS {
                self.mv_clip = ac.fmax(1e-6);
            }
        } else if self.mv_clip > 0.0 && (ac - self.mv_clip).abs() > 0.1 * self.mv_clip + 0.002 {
            self.mv_clip = 0.0;
        }
        self.mv_clip != 0.0
    }

    /// Plain AC A after a row write (ACA_VET_*): true = use this result.
    pub(super) fn aca_vet(&mut self, now: u64, ac: f32, lim: f32) -> bool {
        if self.aca_vet_t == 0 || !ACA_VET {
            return true;
        }
        let p = core::mem::replace(&mut self.aca_prev, ac);
        if (ac - p).abs() <= ACA_VET_REL * ac.fmax(p) + ACA_VET_FS * lim || now >= self.aca_vet_t + ACA_VET_MAX_MS {
            self.aca_vet_t = 0;
            return true;
        }
        false
    }

    /// Averaged ranges (see the +1 digit and FR-05 tables): (window,
    /// restart threshold in codes = ~2 counts, extra digit possible).
    pub(super) fn avg_cfg(&self) -> Option<(usize, i32, bool)> {
        avg_cfg(self.rate, self.acdc, self.mode, self.range)
    }

    /// Code for the value formula: the moving average in averaged ranges
    /// (restarted by a moving-OSR conversion), else the raw code. Also
    /// returns whether the extra digit is shown (`ext_ok`).
    #[inline(never)]
    pub(super) fn avg_code(&mut self, code: i32, slow: bool) -> (f32, bool) {
        match self.avg_cfg() {
            Some((n, thr, ext)) => {
                if !slow {
                    self.avg.reset();
                }
                let mean = self.avg.push(code, n, thr);
                self.avg_n = self.avg.n as u8;
                (mean, ext_ok(ext, self.avg_n))
            }
            None => (code as f32, false),
        }
    }

    pub(super) fn poll_dcv(&mut self, clk: &mut Clock) -> Option<Reading> {
        let ad1 = self.ad1()?;
        if self.r22_drop_one() {
            return None;
        }
        let ad1 = self.fast_code(ad1)?;
        // This conversion ran at the steady OSR of the rate (and not the first
        // one after the switch, which `osr` flags for the next reading).
        let slow = self.r22 == self.steady_osr() && !self.avg_skip;
        self.avg_skip = false;
        let r = self.range as usize;
        let (f, ov) = (self.factor(), self.over());
        let m = self.mode;
        let before = (m, self.range);
        // AC+DC: the OSR stays as write_config left it (ACDC_STOCK_OSR).
        let acdc = self.acdc;
        if !acdc {
            self.dc_rate_osr();
        }
        // After a range change: a conversion that does not agree with the
        // one before is held (VET_*; AC+DC: dc_out keeps the phase count).
        let vet = self.vet_ad1(ad1);
        let (x, lim, dec, unit, si_k, ext) = if m == 1 {
            let (code, ext) = if vet { self.avg_code(ad1, slow) } else { (ad1 as f32, false) };
            let mut v = code * K_ACV[r] * (1.25 / 0.9) / AD1_DIV * cal(0x04 + 4 * r as u32, 1.0)
                - cal(0x14 + 4 * r as u32, 0.0);
            if v < 0.0 {
                v *= DCV_NEGK[r];
            }
            if r == 0 && v.abs() / 20000.0 > 3e-5 {
                v += 1e-4 - v.abs() / 20000.0;
            }
            (v, (f * DEC4[r]).fmin(1000.0), 4 - r as u8, "V", 1.0, ext)
        } else {
            let (code, ext) = if vet { self.avg_code(ad1, slow) } else { (ad1 as f32, false) };
            let mv = code * (1.25 / 0.9) / MV_DIV[r] / (AD1_DIV / 1000.0) * cal(0x24 + 4 * r as u32, 1.0)
                - cal(0x2C + 4 * r as u32, 0.0);
            (mv, f * [10.0, 100.0][r], 3 - r as u8, "mV", 1e-3, ext)
        };
        // Autorange magnitude S+0x60: |DC|, AC+DC: hypot(AC raw, DC). A held
        // conversion steps up on an overload (a range too sensitive must not
        // wait), never down.
        let mag = if self.acdc { hypot(self.ac_raw, x) } else { x.abs() };
        let now = clk.now_ms();
        if m == 1 {
            // (the negative leg counts only with an open-looking V jack)
            self.sent.neg_vok = x > -sentinel::NEG_DCV_MAX_V;
        }
        if m == 3 && acdc {
            // (AC+DC mV's V_GATE, `mv_vside`: the magnitude over the range)
            self.mv_dc_drv = mag > ov * lim;
        } else if m == 3 {
            // plain DC mV's V_GATE: over the range (OL) = a source on V-COM;
            // "free" needs two results in range in a row (`mv_dc_drv` = the
            // last one was over): one stray conversion (a row rewrite of the
            // A-PROT probe) read in range among OL ones in the emulator and
            // let A-PROT trip (loudtest ajack-dcmv-hf, 1 of 3 runs)
            let ol = mag > ov * lim;
            self.sent.v_side(now, ol || self.mv_dc_drv);
            self.mv_dc_drv = ol;
        }
        let hold = vet && self.acs_dc_step(now, x, lim);
        self.tr_dc(now, ad1, x, lim, vet, hold);
        let up = self.over_ok(mag > ov * lim, vet);
        if !self.manual && !acdc {
            // Plain DC V / mV: straight to the range single steps would
            // reach (`dcv_jump`); AC+DC keeps its single steps below.
            let down = vet && mag < 0.1 * lim / ov;
            if up || down {
                self.dcv_jump(clk, mag * si_k, up, ad1.unsigned_abs() as f32 > AD1_CLIP);
            }
        } else if !self.manual {
            if m == 1 {
                if up && r < 3 {
                    self.set(clk, 1, r as i8 + 1, 250);
                } else if self.acdc_down(now, vet && !hold && mag < 0.1 * lim / ov && !self.am_on()) {
                    // (not in an AC+DC method's reference step: it is taken at
                    // the method's range, acdcm.rs)
                    if r > 0 {
                        self.set(clk, 1, r as i8 - 1, 250);
                    } else if self.v_auto & 2 != 0 {
                        self.set(clk, 3, 1, 450);
                    }
                }
            } else if up {
                if r == 0 {
                    self.set(clk, 3, 1, 250);
                } else if self.v_auto & 1 != 0 {
                    self.set(clk, 1, 0, 350);
                }
            } else if r == 1 && self.acdc_down(now, vet && !hold && mag < 0.1 * lim / ov && !self.am_on()) {
                // 600 mV -> 60 mV (opendm40; the stock steps mV only up and
                // leaves 60 mV to a manual choice): the stock's down rule of
                // every other range, below 0.1 x the range / over (58.3 mV;
                // back up above over x 60 mV = 61.8 mV).
                self.set(clk, 3, 0, 250);
            }
        }
        if !vet && !acdc && (self.mode, self.range) != before {
            return None;
        }
        // A held conversion (G2): provisional (dc_out: AC+DC its own way).
        self.dc_out(clk, x, lim, dec, unit, si_k, before, ext, vet).map(|mut rd| {
            rd.prov |= !vet;
            rd
        })
    }

    /// Trace a DC conversion (acdctr.rs); the trigger is an accepted DC
    /// part more than TR_JUMP off the DC part before it.
    pub(super) fn tr_dc(&mut self, now: u64, ad1: i32, x: f32, lim: f32, vet: bool, hold: bool) {
        if !tr::ON || self.tr.on == 0 {
            return;
        }
        let d = self.dc_val;
        let jump = vet && !self.am_on() && d.abs() > 0.01 * lim && (x - d).abs() > tr::TR_JUMP * d.abs();
        let fl = vet as u8 * tr::F_VET | jump as u8 * tr::F_TRIG | hold as u8 * tr::F_HOLD;
        self.tr_ev(now, tr::K_DC, ad1, x, fl);
    }

    /// End of a DC reading (modes 1, 3, 7..9): plain DC, or the DC phase of
    /// AC+DC (FUN_08013734 cases 1, 3, 7..9): shown = hypot(AC filtered, DC),
    /// aux1/aux2 = AC/DC parts; after S+10 + 1 readings back to the AC mode
    /// (DCV / DCmV 800 ms, DCA 900 ms settle) with S+10 = 3 (ACV: 4 results)
    /// or 2 (ACmV, ACA: 3 results). A range / unit
    /// change in AC+DC gives no value this time (stock: OL, m+0xd8 = 0).
    /// `ext`: the value is averaged and shows the extra digit (not in AC+DC).
    /// `vet` false (AC+DC, `vet_ad1`): the result is held, it only counts
    /// for the phase. A DC part that moved by more than ACS_DC_STEP starts
    /// the AC part's settle (an input step).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dc_out(
        &mut self,
        clk: &mut Clock,
        x: f32,
        lim: f32,
        dec: u8,
        unit: &'static str,
        si_k: f32,
        before: (u8, i8),
        ext: bool,
        vet: bool,
    ) -> Option<Reading> {
        let ov = self.over();
        // AC? counts V-tap windows only with a small DC part (sentinel::AC_HINT_DC_MAX).
        self.sent.ac_dc_ok = x.abs() < sentinel::AC_HINT_DC_MAX;
        if !self.acdc {
            let ol = x.abs() / lim > ov;
            let v = if ol { Val::ol(dec, unit) } else { Val::new(x, dec, unit).with_ext(ext) };
            return Some(self.reading(v, x * si_k));
        }
        if self.am_on() {
            return self.am_ref(clk, x, lim, dec, unit, si_k, before);
        }
        if (self.mode, self.range) != before {
            return None;
        }
        let now = clk.now_ms();
        if vet {
            self.acs_dc = x;
            self.dc_val = x;
            self.acdc_seen |= 2;
        }
        self.ac_settle_cap(now);
        let rd = if vet && self.acdc_seen == 3 {
            Some(self.acdc_reading(lim, dec, unit, si_k))
        } else {
            // G2 (a held DC result) / G4 (no AC part yet) / G5 (the AC part
            // settling: its latest result): provisional.
            if vet && self.cpl_auto {
                // (as acdc_reading did for every vetted result: AUTO's
                // part before its first decision, `auto_ac`)
                self.auto_shows_ac(lim);
            }
            let ac = if self.acdc_seen & 1 != 0 {
                self.f_ac
            } else if self.acs_t0 != 0 && self.acs_prev >= 0.0 {
                self.acs_prev
            } else {
                f32::NAN
            };
            Some(self.acdc_prov(ac, x, lim, dec, unit, si_k))
        };
        // A held result leaves no DC part yet (entry, a set from the AC
        // phase): one more DC result before the AC phase (at most
        // VET_HELD_MAX), else that phase would autorange on hypot(AC, 0).
        if self.phase_n == 0 && (vet || self.acdc_seen & 2 != 0) {
            let (to, settle, n) = match self.mode {
                1 => (0, 800, 3),
                3 => (2, 800, 2),
                dm => (dm - 3, 900, 2),
            };
            let r = self.range;
            self.switch_phase(clk, to, r, settle);
            self.phase_n = n;
        } else if self.phase_n > 0 {
            self.phase_n -= 1;
        }
        rd
    }

    pub(super) fn poll_dca(&mut self, clk: &mut Clock) -> Option<Reading> {
        let ad1 = self.ad1()?;
        if self.r22_drop_one() {
            return None;
        }
        let ad1 = self.fast_code(ad1)?;
        // As in poll_dcv: a conversion at the steady OSR may join the window.
        let slow = self.r22 == self.steady_osr() && !self.avg_skip;
        self.avg_skip = false;
        if !self.acdc {
            self.dc_rate_osr();
        }
        // After a range change (VET_*); the OVERLOAD check below still sees
        // every conversion.
        let vet = self.vet_ad1(ad1);
        // The window and the extra digit as DC V (avg_cfg; owner
        // 2026-11-21: in 0.4.24 the digit was enabled in avg_cfg but this
        // flag was dropped here, so it never showed).
        let (code, ext) = if vet { self.avg_code(ad1, slow) } else { (ad1 as f32, false) };
        let (m, r) = (self.mode, self.range as usize);
        let before = (m, self.range);
        let u = (m - 7) as usize; // 0 A, 1 mA, 2 uA
        let i = u * 2 + r;
        let raw = code * 1.25 / (SHUNT[u] * MV_DIV[r] * 0.9) / AD1_DIV * cal(0x94 + 4 * i as u32, 1.0)
            - cal(0xAC + 4 * i as u32, 0.0);
        let mut a = raw;
        if m == 7 && r == 1 && vet {
            ema(0.0007, 0.15, a, &mut self.f_dc);
            a = self.f_dc;
        }
        let lim = (self.factor() * DEC4[u + r]).fmin(if m == 7 { 10.0 } else { f32::MAX });
        let ov = self.over();
        let mag = if self.acdc { hypot(self.ac_raw, raw) } else { a.abs() };
        // OVERLOAD (doc 4.3): the uA / mA shunt over range -> 10 A at once
        // (a held conversion only as the second over-range one, `over_ok`).
        let over = mag > ov * lim;
        let up = self.over_ok(over, vet);
        if self.ovl_trip(clk, u as u8, up) {
            return None;
        }
        let hold = vet && self.acs_dc_step(clk.now_ms(), a, lim);
        self.tr_dc(clk.now_ms(), ad1, raw, lim, vet, hold);
        if !self.manual {
            let lowest = if self.a_auto == 3 { 9 } else { 8 };
            if over {
                if !up {
                    // held over-range conversion: no move either way
                } else if r == 0 {
                    self.set(clk, m, 1, 250);
                } else if m > 7 && self.a_auto & 1 != 0 {
                    self.set(clk, m - 1, 1, 250);
                }
            } else if !self.acdc && vet && mag < 0.1 * lim / ov {
                // Plain DC A: straight down (`dca_down`).
                self.dca_down(clk, mag * [1.0, 1e-3, 1e-6][u]);
            } else if self.acdc_down(clk.now_ms(), vet && !hold && mag < 0.1 * lim / ov) {
                if r == 1 {
                    self.set(clk, m, 0, 250);
                } else if m < lowest && self.ovl_allows(m + 1 - 7) {
                    self.set(clk, m + 1, 0, 350);
                }
            }
        }
        if !vet && !self.acdc && (self.mode, self.range) != before {
            return None;
        }
        let (unit, dec, si_k) = match u {
            0 => ("A", 4 - r as u8, 1.0),
            1 => ("mA", 3 - r as u8, 1e-3),
            _ => ("\u{b5}A", 2 - r as u8, 1e-6),
        };
        let mut rd = self.dc_out(clk, a, lim, dec, unit, si_k, before, ext, vet)?;
        // A held conversion (G2): provisional.
        rd.prov |= !vet;
        if self.burden_show && !self.acdc {
            // Burden voltage, signed (doc 3.15): aux1 is free in DC A.
            rd.aux1 = Some(self.burden_val(u, r, a * si_k, rd.main.ol));
        }
        if m == 8 && !self.acdc {
            // 4-20 mA loop percentage.
            let p = (a.abs() - 4.0) * 6.25;
            rd.aux2 = Some(if p > 125.0 { Val::ol(1, "%") } else { Val::new(p, 1, "%") });
        }
        Some(rd)
    }

    /// AC+DC reading (either phase): hypot(AC filtered, DC part), parts in
    /// aux1 / aux2, reported with the DC mode. AUTO coupling: main = the
    /// part it shows (`auto_shows_ac`), reported with that part's mode.
    pub(super) fn acdc_reading(&mut self, lim: f32, dec: u8, unit: &'static str, si_k: f32) -> Reading {
        let dm = dc_mode_of(self.mode);
        let t = hypot(self.f_ac, self.dc_val);
        let (v, mode) = if !self.cpl_auto {
            (t, dm)
        } else if self.auto_shows_ac(lim) {
            (self.f_ac, ac_mode_of(dm))
        } else {
            (self.dc_val, dm)
        };
        self.auto_total_si = t * si_k;
        #[cfg(feature = "acdc-meth")]
        {
            self.am.n_rd = self.am.n_rd.wrapping_add(1);
        }
        let ol = v.abs() / lim > self.over();
        let mut rd = self.reading(if ol { Val::ol(dec, unit) } else { Val::new(v, dec, unit) }, v * si_k);
        rd.mode = mode;
        rd.aux1 = Some(part(self.f_ac, lim, dec, unit));
        rd.aux2 = Some(part(self.dc_val, lim, dec, unit));
        // G7: AUTO before its first decision with an AC part above the
        // floor (auto_eval waits for it to settle on one side): provisional.
        let fl = if self.mode <= 3 { AUTO_FLOOR_V } else { AUTO_FLOOR_A };
        rd.prov = self.cpl_auto && self.auto_n == 0 && self.f_ac > fl[0] * lim;
        self.prov_side = rd.prov;
        rd
    }

    /// A provisional AC+DC / AUTO reading (`Reading::prov`) from this AC
    /// result / DC part (`ac` NaN: not measured yet, dashes in its row);
    /// changes no state. AUTO shows the part `auto_ac` names.
    pub(super) fn acdc_prov(&self, ac: f32, dc: f32, lim: f32, dec: u8, unit: &'static str, si_k: f32) -> Reading {
        let dm = dc_mode_of(self.mode);
        let (v, mode) = if !self.cpl_auto {
            (hypot(if ac.is_nan() { 0.0 } else { ac }, dc), dm)
        } else if self.auto_ac && !ac.is_nan() {
            (ac, ac_mode_of(dm))
        } else {
            (dc, dm)
        };
        let ol = v.abs() / lim > self.over();
        let mut rd = self.reading(if ol { Val::ol(dec, unit) } else { Val::new(v, dec, unit) }, v * si_k);
        rd.mode = mode;
        rd.aux1 = Some(part(ac, lim, dec, unit));
        rd.aux2 = Some(part(dc, lim, dec, unit));
        rd.prov = true;
        rd
    }

    /// AUTO: the part to show now (true = AC) for range full scale `lim`:
    /// the decided one, or before the first evaluation of this session the
    /// DC, AC only above the floor with no DC part (|DC| below the off
    /// floor: no first AC part's overshoot shown). Sets `auto_ac`.
    pub(super) fn auto_shows_ac(&mut self, lim: f32) -> bool {
        if self.auto_n == 0 {
            let fl = if self.mode <= 3 { AUTO_FLOOR_V } else { AUTO_FLOOR_A };
            self.auto_ac = self.f_ac > fl[0] * lim && self.dc_val.abs() < fl[1] * lim;
        }
        self.auto_ac
    }

    /// AUTO: one evaluation per AC+DC cycle (end of the AC phase, both parts
    /// fresh; constants AUTO_*): the first decides, later ones switch the
    /// part after AUTO_VOTES cycles in a row wanted the other one.
    pub(super) fn auto_eval(&mut self, lim: f32, now: u64) {
        let fl = if self.mode <= 3 { AUTO_FLOOR_V } else { AUTO_FLOOR_A };
        let (a, d) = (self.f_ac, self.dc_val.abs());
        if self.auto_n == 0 {
            // Wait for the AC part to settle on one side (AUTO_SETTLE_K);
            // DC when it does not within AUTO_TIE_MS.
            if a > fl[0] * lim {
                let settled = self.auto_t0 != 0
                    && AUTO_SETTLE_K * (a - self.auto_prev).abs() < (a - d).abs()
                    && (a - d).abs() > AUTO_TIE * d;
                self.auto_prev = a;
                if self.auto_t0 == 0 {
                    self.auto_t0 = now.max(1);
                }
                let late = now.saturating_sub(self.auto_t0) >= AUTO_TIE_MS;
                if !settled && !late {
                    self.auto_shows_ac(lim);
                    return;
                }
                self.auto_ac = settled && a > d;
            } else {
                self.auto_ac = false;
            }
            self.auto_t0 = 0;
            self.auto_n = 1;
            self.auto_votes = 0;
            return;
        }
        self.auto_n = self.auto_n.saturating_add(1);
        let want = if self.auto_ac { a >= fl[1] * lim && a >= AUTO_TO_DC * d } else { a > fl[0] * lim && a > AUTO_TO_AC * d };
        if want == self.auto_ac {
            self.auto_votes = 0;
        } else {
            self.auto_votes += 1;
            if self.auto_votes >= AUTO_VOTES {
                self.auto_ac = want;
                self.auto_votes = 0;
            }
        }
    }

    pub(super) fn poll_ac(&mut self, clk: &mut Clock, now: u64) -> Option<Reading> {
        let m = self.mode;
        let need = if m <= 2 { hy::INTF_RMS | hy::INTF_LPF } else { hy::INTF_RMS };
        let intf = hy::read1(hy::R_INTF);
        // Plain AC V / mV after a reset (`ac_lead`): no result latched during
        // the settle, nor the one integrated across its end; the next seeds.
        // (AC A: its own vet, ACA_VET_*: two results in a row must agree.)
        let lead = self.ac_lead;
        if lead == 2 || (lead == 1 && intf & need == need) {
            self.ac_lead = lead - 1;
            return None;
        }
        if intf & need != need {
            return None;
        }
        let mut b = [0u8; 20];
        hy::read(hy::R_AD1, &mut b);
        if matches!(self.sent.kind, Kind::PeakA | Kind::PeakV) {
            // A-JACK on AD1's peak hold (PB1 - PB3; V-JACK? in AC A: SENSE
            // - PB5): PKHMIN / PKHMAX came with this read; restart the hold
            // for the next result.
            self.sent.sample_peak(now, hy::s24(&b[14..17]), hy::s24(&b[17..20]));
            if self.sent.alt {
                self.dc_hint_window(now);
            } else if PKH_RESTART {
                hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
                hy::write(0x29, &[self.r29]);
            }
        }
        let rms = (b[9] as u64) | (b[10] as u64) << 8 | (b[11] as u64) << 16 | (b[12] as u64) << 24
            | ((b[13] & 0x1F) as u64) << 32;
        let sq = sqrt(rms as f32);
        let lpf = (((b[6] as u32) << 13 | (b[7] as u32) << 21 | (b[8] as u32) << 29) as i32 >> 13) as f32;
        let r = self.range as usize;
        let (f, ov) = (self.factor(), self.over());
        let (s, ci, g_rms, o_rms, g_lpf, o_lpf) = match m {
            0 => (K_ACV[r] * 1.25 / 262_144.0, r, 0x34, 0x44, 0x64, 0x74),
            2 => (1.25 / MV_DIV[r] / 262.144, r, 0x54, 0x5C, 0x84, 0x8C),
            _ => {
                let u = (m - 4) as usize;
                (1.25 / (SHUNT[u] * MV_DIV[r]) / 262_144.0, u * 2 + r, 0xC4, 0xDC, 0xF4, 0x10C)
            }
        };
        let ci = ci as u32;
        let mut ac = sq * s * cal(g_rms + 4 * ci, 1.0) - cal(o_rms + 4 * ci, 0.0);
        let dcp = lpf * s * cal(g_lpf + 4 * ci, 1.0) - cal(o_lpf + 4 * ci, 0.0);
        let over = sq > 262_144.0;
        if m == 2 && self.sent.vgate {
            // (over the converter range: NaN, no verdict but the PB1 one)
            self.mv_vside(now, dcp.abs(), if over { f32::NAN } else { core::f32::consts::SQRT_2 * sq * s });
        }
        if over {
            return None;
        }
        if self.diag_on {
            if !self.acdc && self.diag[self.diag_k as usize % ACDC_DIAG_N].n >= 4 {
                self.diag_k = self.diag_k.wrapping_add(1);
                self.diag[self.diag_k as usize % ACDC_DIAG_N] = AcPhaseDiag::EMPTY;
            }
            let e = &mut self.diag[self.diag_k as usize % ACDC_DIAG_N];
            let j = e.n as usize;
            if j == 0 {
                e.late_ms = now.saturating_sub(self.deadline).min(u16::MAX as u64) as u16;
            }
            if j < 4 {
                let t0 = self.diag_t;
                e.sq[j] = sq as u32;
                e.lpf[j] = lpf as i32;
                e.dcp[j] = dcp;
                e.dt[j] = now.saturating_sub(t0).min(u16::MAX as u64) as u16;
                e.fl[j] = intf as u16 | if self.diag_ctr > 0 { 0x100 } else { 0 };
                e.n += 1;
            }
            self.diag_t = now;
            self.diag_ctr = 0;
        }
        if ac < 0.0 {
            ac = 0.0;
        }
        let (thr, a_rms, a_lpf) = match m {
            0 => (ACV_WIN[r], 0.25, 0.25),
            2 => (ACMV_WIN[r], 0.35, 0.35),
            _ => (ACA_WIN[(m - 4) as usize * 2 + r], 0.15, 0.35),
        };
        let lim = match m {
            0 => (f * DEC4[r]).fmin(1000.0),
            2 => f * [10.0, 100.0][r],
            _ => (f * DEC4[(m - 4) as usize + r]).fmin(if m == 4 { 10.0 } else { f32::MAX }),
        };
        // Plain AC A: over-range results within AC_OVER_HOLD_MS of the
        // first result after a row write are held back (no reading, no range
        // move, no OVERLOAD / AUTO hop): device 40728b8, CONF:CURR:AC 10 then
        // 0.06 with the A jack empty read OL on the first 60 mA result(s)
        // (the 10 mohm -> 0.5 ohm shunt, PB2 -> PB1 and x1 -> x10 step
        // through the RMS / LPF blocks) and the OVERLOAD rule fell back to
        // 10 A. A real over range still reads over after the hold and acts
        // then; one that starts later acts at once.
        if m >= 4 && !self.acdc {
            if self.ac_over_until == 0 {
                self.ac_over_until = now + AC_OVER_HOLD_MS;
            }
            if now < self.ac_over_until && sqrt(ac * ac + 0.25 * dcp * dcp) > ov * lim {
                return None;
            }
        }
        // Plain AC A after a row write: held (provisional) until two results
        // in a row agree (ACA_VET_*). Plain AC V after a range step: until
        // the node's DC has settled (ACV_DC_*).
        if self.acv_vet && (dcp.abs() <= ACV_DC_K * ac + ACV_DC_FS * lim || now >= self.aca_vet_t + ACA_VET_MAX_MS) {
            self.acv_vet = false;
        }
        let held = !self.acdc && (self.acv_vet || (m >= 4 && !self.aca_vet(now, ac, lim)));
        // Plain AC after a reset: the first used result seeds the filters.
        let first = !self.acdc && !held && core::mem::take(&mut self.ac_seed);
        if first {
            self.f_lpf = dcp;
        } else if !held {
            ema(thr, a_lpf, dcp, &mut self.f_lpf);
        }
        let (unit, dec, si_k) = match m {
            0 => ("V", 4 - r as u8, 1.0),
            2 => ("mV", 3 - r as u8, 1e-3),
            4 => ("A", 4 - r as u8, 1.0),
            5 => ("mA", 3 - r as u8, 1e-3),
            _ => ("\u{b5}A", 2 - r as u8, 1e-6),
        };
        let acdc = self.acdc;
        // AC+DC after a range change or an input step: the AC part settles
        // first (ACS_STEP); its results are discarded until then (the first
        // good one seeds the EMA), and they move no range. A result far
        // above the AC part (ACS_JUMP) is such a step seen in the AC phase.
        if acdc && self.acs_t0 == 0 && self.acdc_seen & 1 != 0 && ac > ACS_JUMP * self.f_ac + ACS_JUMP_FLOOR * lim {
            self.acs_begin(now, true);
        }
        let was = self.acs_t0 != 0;
        let settling = acdc && self.ac_settle_step(now, ac, lim);
        if tr::ON && self.tr.on != 0 {
            self.tr_ev(now, tr::K_AC, sq as i32, ac, settling as u8 * tr::F_SETTLING);
        }
        let seed = (acdc && was && !settling) || first;
        // AC+DC: every other result after the settle deadline goes through
        // the EMA (thr = the plain-AC window, a 0.25 V / 0.35 mV / 0.15 A),
        // as the stock (stock/re/docs/history/acdc-stock-vs-opendm40.md 8.2).
        if seed {
            self.ac_raw = ac;
            self.f_ac = ac;
        } else if !settling && !held {
            self.ac_raw = ac;
            ema(thr, a_rms, ac, &mut self.f_ac);
        }

        // AC+DC: hypot(AC, last DC part) for every quantity.
        let mag = if acdc {
            hypot(ac, self.dc_val)
        } else if m <= 2 {
            ac
        } else {
            sqrt(ac * ac + 0.25 * dcp * dcp)
        };
        let before = (m, self.range);
        // OVERLOAD (doc 4.3): the uA / mA shunt over range -> 10 A at once.
        if m >= 4 && !settling && self.ovl_trip(clk, m - 4, mag > ov * lim) {
            return None;
        }
        if !self.manual && !settling {
            let up = mag > ov * lim;
            // AC+DC: no step down here, only in the DC phase (ACDC_DOWN_MS).
            let down = mag < 0.1 * lim / ov && !acdc && !held;
            let mv_hold = m == 0 && r == 0 && !acdc && self.mv_clip_holds(now, ac);
            match m {
                // AC+DC: a V / mV range change is applied through the DC
                // phase (600 ms, S+10 = 2); unit changes go to the DC mode.
                0 => {
                    if (up && r < 3) || (down && r > 0) {
                        let mut to = if up { r as i8 + 1 } else { r as i8 - 1 };
                        // Plain AC V: down straight to the range single
                        // steps would reach (`chain_settle`'s rule).
                        while !up && !acdc && to > 0 && mag < 0.1 * self.factor() * DEC4[to as usize] / ov {
                            to -= 1;
                        }
                        if acdc {
                            self.switch_phase(clk, 1, to, 600);
                            self.phase_n = 2;
                        } else {
                            self.set(clk, 0, to, 450);
                        }
                    } else if down && self.v_auto & 2 != 0 && !mv_hold {
                        self.set(clk, if acdc { 3 } else { 2 }, 1, 600);
                    }
                }
                2 => {
                    // The input clipped (MV_CLIP_K): over range whatever
                    // the RMS says.
                    let clip = !acdc && dcp.abs() + core::f32::consts::SQRT_2 * ac > MV_CLIP_K * lim;
                    let up = up || clip;
                    if clip && r == 1 {
                        self.mv_clip = -1.0;
                    }
                    if up && r == 0 {
                        if acdc {
                            self.switch_phase(clk, 3, 1, 600);
                            self.phase_n = 2;
                        } else {
                            self.set(clk, 2, 1, 450);
                        }
                    } else if up && self.v_auto & 1 != 0 {
                        self.set(clk, acdc as u8, 0, 350);
                    } else if down && r == 1 {
                        // 600 mV -> 60 mV, as DC mV (poll_dcv); AC+DC steps
                        // down in its DC phase only (`down` is false here).
                        self.set(clk, 2, 0, 450);
                    }
                }
                _ => {
                    if up && r == 0 {
                        self.set(clk, m, 1, 550);
                    } else if up && m > 4 && self.a_auto & 1 != 0 {
                        self.set(clk, m - 1, 0, 650);
                    } else if down && r == 1 {
                        self.set(clk, m, 0, 550);
                    } else if down && r == 0 && m < if self.a_auto == 3 { 6 } else { 5 } && self.ovl_allows(m + 1 - 4) {
                        self.set(clk, m + 1, 1, 650);
                    }
                }
            }
        }
        // A plain autorange step: `set` reset the AC filters (a range step,
        // or `reset_values` for a unit change), so `f_ac` below would be 0 on
        // the new range; no reading until the new row's first result.
        if !acdc && (self.mode, self.range) != before {
            return None;
        }
        if acdc {
            // AC phase of AC+DC (FUN_08013734 cases 0, 2, 4..6): shown =
            // hypot(AC filtered, DC part) on every result. After S+10 + 1
            // results (ACV 4, ACmV / ACA 3) to the DC mode (ACV 600 ms + R32 =
            // 0x38, ACmV 500 ms, ACA 700 ms) for 3 results (S+10 = 2; the DC
            // part is not averaged in AC+DC, the last one is shown).
            if (self.mode, self.range) != before {
                return None;
            }
            // Settling: AC+DC has no reading (`ac_settle_start`); AUTO
            // shows its part with the AC part held.
            if !settling {
                self.acdc_seen |= 1;
            }
            if self.acdc_seen != 3 || settling {
                // No reading before both parts were measured.
            } else if self.cpl_auto && self.phase_n == 0 {
                self.auto_eval(lim, now);
            }
            let rd = if self.acdc_seen == 3 {
                Some(self.acdc_reading(lim, dec, unit, si_k))
            } else if self.acdc_seen & 2 != 0 {
                // G5: the AC part settling (its latest result), provisional.
                Some(self.acdc_prov(ac, self.dc_val, lim, dec, unit, si_k))
            } else {
                None
            };
            if ACDC_FREQ_RESTART && m >= 4 {
                self.freq_secondary(now, 0xF0);
            }
            if self.phase_n == 0 {
                let r = self.range;
                self.switch_phase(clk, if m <= 2 { m + 1 } else { m + 3 }, r, match m {
                    0 => 600,
                    2 => 500,
                    _ => 700,
                });
                if m == 0 {
                    hy::write(0x32, &[0x38]);
                    self.tr_ev(now, tr::K_R32, 0, 0.0, 0);
                }
                self.phase_n = 2;
            } else {
                self.phase_n -= 1;
            }
            return rd;
        }
        if held {
            if (self.mode, self.range) != before {
                return None;
            }
            let mut rd = self.reading(if ac / lim > ov { Val::ol(dec, unit) } else { Val::new(ac, dec, unit) }, ac * si_k);
            rd.prov = true;
            return Some(rd);
        }
        let ol = self.f_ac / lim > ov;
        let v = self.f_ac;
        let mut rd = self.reading(if ol { Val::ol(dec, unit) } else { Val::new(v, dec, unit) }, v * si_k);
        self.freq_secondary(now, 0xF0);
        let (fv, dv) = self.freq_vals(true);
        rd.aux1 = Some(fv);
        // AC A: the burden voltage (RMS, doc 3.15) instead of the duty cycle.
        rd.aux2 = Some(if m >= 4 && self.burden_show { self.burden_val((m - 4) as usize, r, v * si_k, ol) } else { dv });
        Some(rd)
    }

    /// Burden voltage readout (doc 3.15): `amps` (signed DC / RMS) x the
    /// R_path of shunt `u` (0 A, 1 mA, 2 uA; the power meter's setting,
    /// POW:BURD, default the bare shunt) on range `r`. The unit and decimals
    /// follow the range's burden at the OL limit (stable while the reading
    /// moves, at most 4 digits: the AC slot's box holds 5 characters):
    /// < 0.1 V mV x.xx, < 1 V mV x.x, < 10 V V x.xxx, < 100 V V x.xx.
    pub(super) fn burden_val(&self, u: usize, r: usize, amps: f32, ol: bool) -> Val {
        let rp = self.pw.r_path[u.min(2)];
        let fs = sentinel::current_fs(u as u8, r as u8) * rp * self.over();
        let (k, dec, unit) = if fs < 0.1 {
            (1000.0, 2, "mV")
        } else if fs < 1.0 {
            (1000.0, 1, "mV")
        } else if fs < 10.0 {
            (1.0, 3, "V")
        } else if fs < 100.0 {
            (1.0, 2, "V")
        } else {
            (1.0, 1, "V")
        };
        if ol { Val::ol(dec, unit) } else { Val::new(amps * rp * k, dec, unit) }
    }

    /// FETC:BURD?: the burden voltage (V) of a reading of a current function
    /// (DC signed, AC / AC+DC the RMS) with the R_path of its shunt; None
    /// outside the A functions, in the power meter or over range. AUTO
    /// coupling: the total RMS (AC+DC) as in AC+DC, not the part shown
    /// (that is what drops across the shunt; a mixed signal's shown part
    /// understated it), over range by the total; `auto_total_si` belongs
    /// to the latest reading, which `r` is (app.rs `last_raw`).
    #[inline(never)] // .cold (link-native.x): SCPI only
    pub fn burden_of(&self, r: &Reading) -> Option<f32> {
        let u = sentinel::shunt_of(r.mode).filter(|_| r.power.is_none() && !r.main.ol)?;
        let i = if r.cpl_auto {
            let t = self.auto_total_si;
            if t > sentinel::current_fs(u, r.range.max(0) as u8) * self.over() {
                return None;
            }
            t
        } else {
            r.si
        };
        Some(i * self.pw.r_path[u as usize])
    }

    /// AC+DC: R20 for the frequency counter restart of a DC phase - the
    /// comparator stays on the sentinel's node (PB1 / SENSE; the counter
    /// then counts that node, AC+DC shows no frequency), else the stock's
    /// PB4 (0xF0).
    pub(super) fn acdc_src(&self) -> u8 {
        match self.sent.kind {
            Kind::CmpA => sentinel::R20_PB1,
            Kind::CmpV => sentinel::R20_SENSE,
            _ => 0xF0,
        }
    }
}
