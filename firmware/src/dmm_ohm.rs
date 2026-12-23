//! Ohms, continuity and diode (dmm.rs `Dmm`).

use crate::num::F32Ops;
use super::*;

impl Dmm {
    pub(super) fn poll_ohm(&mut self, clk: &mut Clock, now: u64) -> Option<Reading> {
        let ad1 = self.ad1()?;
        if self.r22_drop_one() {
            return None;
        }
        // OCOMP: an A / B pair's compensated code; none from the phases
        // between (ocomp.rs). Ohm r0..r3 only (not 600 Mohm, whose own two
        // phases already take the jack and FB apart; not the higher ranges,
        // whose nodes settle slowly), not during the fuse check.
        let ad1 = if self.ocomp && (self.range as u8) <= 3 && self.fuse_job.is_none() { self.oc_step(ad1, now)? } else { ad1 };
        // Autorange r0..r6, r1..r6 with the "ON" variant (`ohm_auto_floor`).
        let r = self.range.clamp(0, 6) as usize;
        let r22 = hy::read1(0x22);
        let steady = self.steady_osr();
        let slow = r22 == steady && !self.avg_skip;
        self.avg_skip = false;
        // LIVE?: a passive Rx never gives a negative code; a source of the
        // other polarity does (0.24 % of full scale: far above the noise).
        self.live = ad1 < -LIVE_CODE;
        let g = ohm_row_gain(r, cal(0x124 + 4 * r as u32, 1.0), cal(0x128, 1.0), cal(0x24, 1.0), cal(0x28, 1.0)) * OHM_RREF[r] / 0.9 / AD1_DIV;
        let k0 = cal(0x144, 0.0);
        let lim = self.factor() * OHM_DEC[r];
        let ov = self.over();
        // Vet this conversion (OHM_VET_*) on its raw value, before the
        // average: a provisional one starts the average over.
        let raw = ad1.unsigned_abs() as i32;
        let kraw = (raw as f32 * g - k0).fmax(0.0);
        let x = if kraw / lim > ov { f32::INFINITY } else { kraw };
        let p = core::mem::replace(&mut self.ohm_prev, x);
        if (x.is_infinite() && p.is_infinite()) || (x - p).abs() <= OHM_VET_REL * p.abs() + OHM_VET_CNT * lim / 60000.0 {
            self.ohm_ok = true;
            self.ohm_agreed = true;
        } else if now >= self.ohm_t0 + OHM_VET_MAX_MS {
            self.ohm_ok = true;
        }
        let prov = !self.ohm_ok;
        let (code, ext) = if prov {
            self.avg.reset();
            (raw as f32, false)
        } else {
            self.avg_code(raw, slow)
        };
        // Below 0 only by the offset k0 at most (`raw` is unsigned), a few
        // tens of mohm: shown with `ohm_neg`, else clamped as the stock.
        // The range logic below works on the clamped value.
        let kneg = code * g - k0;
        let kohm = kneg.fmax(0.0);
        let ol = kohm / lim > ov;
        if ol {
            if r22 != 0x13 {
                hy::write(0x22, &[0x13]);
                self.r22_dropping();
            }
        } else if r22 != steady && !(r22 == OSR_EARLY && self.r22_early()) {
            // Within R22_DROP_WIN_MS of the row write the in-range OSR is
            // OSR_EARLY (two dropped conversions of 100 ms, not of 400 ms at
            // MED / SLOW); the steady one after it (R22_LATE).
            let steady = if self.r22_early() { OSR_EARLY } else { steady };
            hy::write(0x22, &[steady]);
            self.deadline = now + 150;
            self.avg_skip = true;
            self.r22_dropping();
        }
        if !self.manual {
            let q = ov * lim / (kohm + 1e-5);
            // OL on a row a step down reached (OHM_BAND): the next
            // conversion confirms it (until then it is grey, as any first
            // one), then back to the range it came from, held there.
            let back = (self.ohm_down_r > r as i8).then_some((self.ohm_down_r, self.ohm_down_k));
            let held = self.ohm_blk_r == r as i8 && kohm * OHM_BAND >= self.ohm_blk_k && kohm <= self.ohm_blk_k * OHM_BAND;
            if q < 1.0 {
                if let Some((to, k)) = back {
                    if self.ohm_ok {
                        self.ohm_settled = false;
                        self.set(clk, 10, to, 150);
                        self.ohm_blk_r = to;
                        self.ohm_blk_k = k;
                        return None;
                    }
                } else if r < 6 {
                    let to = if self.ohm_settled { 6 } else { r as i8 + 1 };
                    self.ohm_settled = false;
                    self.set(clk, 10, to, 150);
                    return None;
                }
            } else if q > 10.0 * ov * ov && r as i8 > self.ohm_auto_floor() && !held {
                // Down below 0.1 * lim / over, as V / A. The stock tests
                // q > 10 (R < over * lim / 10), which is exactly the next lower
                // range's up threshold: no hysteresis band at all. 600 -> 60
                // ohm (not in the stock autorange) by the same rule: down
                // below 58.25 ohm, up above 61.8 ohm (DM40C, over 1.03).
                let step = if now < self.entry + OHM_SINGLE_MS {
                    1
                } else if q > 1e5 {
                    5
                } else if q > 1e4 {
                    4
                } else if q > 1e3 {
                    3
                } else if q > 100.0 {
                    2
                } else {
                    1
                };
                self.ohm_settled = false;
                self.set(clk, 10, (r as i8 - step).max(self.ohm_auto_floor()), 150);
                self.ohm_down_r = r as i8;
                self.ohm_down_k = kohm;
                return None;
            } else {
                // In range (or held, OHM_BAND). The first such conversion
                // is the vet's reference (grey), no longer a 150 ms wait
                // (the vet needs the next conversion anyway).
                self.ohm_settled = true;
                self.ohm_down_r = -1;
            }
        }
        let kohm = if self.ohm_neg { kneg } else { kohm };
        self.ohm_raw = if ol { f32::NAN } else { kneg * 1e3 };
        // Ohm null: the leads' resistance off (after the range logic, which
        // works on what the jack sees); below 0 only as `ohm_neg` allows.
        let kohm = if self.ohm_null > 0.0 {
            let k = kohm - self.ohm_null * 1e-3;
            if self.ohm_neg { k } else { k.fmax(0.0) }
        } else {
            kohm
        };
        // Stock formats (r < 2: x1000 ohm, fmt r + 1): r0 60.000 ohm.
        let (v, dec, unit) = match r {
            0 | 1 => (kohm * 1000.0, 3 - r as u8, "\u{3a9}"),
            2..=4 => (kohm, 6 - r as u8, "k\u{3a9}"),
            _ => (kohm * 1e-3, 9 - r as u8, "M\u{3a9}"),
        };
        let val = if ol { Val::ol(dec, unit) } else { Val::new(v, dec, unit).with_ext(ext) };
        let mut rd = self.reading(val, kohm * 1e3);
        // Provisional: drawn grey; the sentinel / watchdog still see it
        // (`prov_side`, as AUTO's G7), only the output is provisional.
        rd.prov = prov;
        self.prov_side = prov;
        Some(rd)
    }

    /// Ohm r7, the experimental 600 Mohm (`OHM600`): one phase step per AD1
    /// result, a reading when both phases are in (~2 s at skip 2, keep 3).
    pub(super) fn poll_ohm600(&mut self, clk: &mut Clock) -> Option<Reading> {
        if !self.manual {
            // Not in the autorange (whatever released the manual range).
            self.set(clk, 10, OHM_AUTO_TOP, 150);
            return None;
        }
        let code = self.ad1()?;
        let mut done = None;
        if let Some(r32) = self.o6.step(code, &mut done) {
            // OP1's input for the next phase, the conversion restarted.
            let r23 = OHM600_ROW[3];
            hy::write(0x23, &[r23 & !0x80]);
            hy::write(0x32, &[r32]);
            hy::write(0x23, &[r23]);
        }
        let (a, b) = done?;
        // The leak is learned on 600 Mohm only: in nS a high resistor (below
        // ~0.14 nS) would pass for open leads. nS takes the learned one.
        let ns = self.range == OHMNS;
        if !ns {
            self.o6.learn(a, b);
        }
        // LIVE?: the jack below COM, or driven above OP3's side of Rref.
        self.live = a < -LIVE_CODE || b - a < -LIVE_CODE;
        // Final from the first reading on: each one is already the median of
        // 3 results per phase after the switch transient (device 2026-10-28:
        // the first 5.568 Mohm, then 5.569 .. 5.571), and a provisional one
        // never reaches SCPI (a mains-noisy input restarting the average
        // would have kept it so).
        if ns {
            let val = match self.o6.ns(a, b, self.over() * NS_FS) {
                Some(g) => {
                    let v = self.o6.average(g, NS_STEP_FLOOR);
                    Val::new(v, 2, "nS")
                }
                None => {
                    self.o6.hn = 0;
                    Val::ol(2, "nS")
                }
            };
            let si = if val.ol { 2.0 * NS_FS * 1e-9 } else { val.v * 1e-9 };
            return Some(self.ohm600_reading(val, si, false));
        }
        let (val, si, prov) = match self.o6.kohm(a, b, self.over()) {
            Some(k) => {
                let v = self.o6.average(k, 1.0);
                let dec = self.o6.decimals(v * 1e-3);
                let ext = self.o6.ext(dec);
                (Val::new(v * 1e-3, dec, "M\u{3a9}").with_ext(ext), v * 1e3, false)
            }
            None => {
                self.o6.hn = 0;
                (Val::ol(1, "M\u{3a9}"), 2.0 * OHM600_FS * 1e3, false)
            }
        };
        Some(self.ohm600_reading(val, si, prov))
    }

    /// DBG:OHM6 (Some: set the fields that are numbers) / DBG:OHM6?.
    /// Firmware only (the host tests that include dmm.rs have no scpi).
    #[cfg(target_os = "none")]
    #[inline(never)] // .cold (link-native.x): one SCPI command
    #[cfg_attr(not(feature = "dbg-ohm6"), allow(dead_code))]
    pub fn ohm600_dbg(&mut self, set: Option<[f32; 5]>, out: &mut crate::scpi::Scpi) {
        let o = &mut self.o6;
        if let Some(v) = set {
            if v[0] > 0.5 && v[0] < 2.0 {
                o.gain = v[0];
            }
            if v[1].is_finite() {
                o.off = v[1] * 1e-6;
            }
            if v[2] >= 0.0 && v[2] <= 8.0 {
                o.skip = v[2] as u8;
            }
            if v[3] >= 1.0 && v[3] <= 8.0 {
                o.keep = v[3] as u8;
            }
            // A leak value freezes the learning; a negative one restarts it.
            if v[4] < 0.0 {
                o.learn_on = true;
                o.leak = 0.0;
                o.leak_n = 0;
            } else if v[4].is_finite() {
                o.leak = v[4] * 1e-9;
                o.leak_n = 1;
                o.learn_on = false;
            }
            // The phase under way starts over (OP1's input stays), the
            // average too.
            o.n = 0;
            o.hn = 0;
            return;
        }
        let (a, b) = o.last;
        for (i, x) in [o.gain, o.off * 1e6, o.skip as f32, o.keep as f32, o.leak * 1e9, a as f32 * OHM600_V, b as f32 * OHM600_V].into_iter().enumerate() {
            if i > 0 {
                out.put_bytes(b",");
            }
            out.put_f32(x);
        }
    }

    pub(super) fn ohm600_reading(&mut self, val: Val, si: f32, prov: bool) -> Reading {
        let mut rd = self.reading(val, si);
        rd.prov = prov;
        self.prov_side = prov;
        rd
    }

    pub(super) fn poll_cont(&mut self) -> Option<Reading> {
        let ad1 = self.ad1()?;
        self.osr(ad1, 0x206, 0x14);
        // Negative results (a source, a diode the wrong way or a charged
        // capacitor on the jacks) clamp to 0 as the stock (dmm_v2_6.h m+0x18:
        // only its raw mode skips the clamp); emulator cross table.
        let ohm = -(ad1 as f32) * cal(0x15C, 1.0) / 0.9 / (AD1_DIV / 1000.0) - cal(0x160, 0.0);
        self.live = ohm < -LIVE_CONT_OHM;
        let ohm = ohm.fmax(0.0);
        let ol = ohm > 1000.0;
        Some(self.reading(if ol { Val::ol(2, "\u{3a9}") } else { Val::new(ohm, 2, "\u{3a9}") }, ohm))
    }

    pub(super) fn poll_diode(&mut self, now: u64) -> Option<Reading> {
        let ad1 = self.ad1()?;
        let g = cal(0x164, 1.0);
        let mut v = ad1 as f32 * g * 1.25 * 10.0 / 0.9 / AD1_DIV - cal(0x168, 0.0);
        self.live = v < -LIVE_DIODE_V;
        if v < 0.0 {
            v = 0.0;
        }
        ema(0.0012, 0.05, v, &mut self.f_diode);
        let v = self.f_diode;
        let ol = v / 3.0 > 1.04;
        let class = if v < 0.022 {
            0
        } else if v < 0.45 {
            1
        } else if v < 0.75 {
            2
        } else if v < 1.5 {
            3
        } else {
            4
        };
        if class != self.beep_class {
            self.beep_class = class;
            self.beep_e = 0;
            self.beep_n = 0;
            self.beep_next = now;
        } else {
            self.beep_n = self.beep_n.saturating_add(1);
        }
        let mut rd = self.reading(if ol { Val::ol(4, "V") } else { Val::new(v, 4, "V") }, v);
        // Aux "ohm" readout (stock m+0xdc = V*gain/0.765, shown only below 1.04).
        let k = v * g / 0.765;
        rd.aux2 = Some(if k < 1.04 { Val::new(k * 1000.0, 1, "\u{3a9}") } else { Val::ol(1, "\u{3a9}") });
        Some(rd)
    }

    /// The continuity / diode beeper sounds now (or would, at volume 0 % /
    /// `mute`): 1 = a short (continuity's comparator, diode's continuous
    /// tone below 22 mV), 2 = a diode pattern's on phase, 0 = silent (and
    /// in every other function, while the source (DBG:SRC) or the power
    /// meter has the row).
    pub fn beeping(&self) -> u8 {
        if !self.beep_on || self.pw.on || src::active() || self.suspended {
            return 0;
        }
        match self.mode {
            11 => 1,
            12 if self.beep_class == 0 => 1,
            12 => 2,
            _ => 0,
        }
    }

    /// Diode beep patterns through the HY3131 CMP pin buffer (R20 0xb4 / 0xb0).
    pub(super) fn diode_beep(&mut self, now: u64) {
        if self.mode != 12 || now < self.beep_next || src::active() {
            return;
        }
        let (on, step, max_e) = match self.beep_class {
            0 => (true, 50, 0),
            1 if self.beep_n <= 6 => (self.beep_e & 1 == 0, 50, 4),
            2 if self.beep_n <= 6 => (self.beep_e & 1 == 0, 100, 2),
            3 if self.beep_n <= 6 => (self.beep_e & 1 != 0, 25, 7),
            _ => (false, 100, 0),
        };
        hy::write(0x20, &[if on { 0xB4 } else { 0xB0 }]);
        self.beep_on = on;
        if self.beep_e < max_e {
            self.beep_e += 1;
        }
        self.beep_next = now + step;
    }
}
