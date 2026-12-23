//! Corrections and temperatures of the multimeter (dmm.rs `Dmm`): Null of the
//! ohms, OCOMP, the temperature correction and its sensors, the T/C and RTD
//! parameters.

use crate::num::F32Ops;
use super::*;

impl Dmm {
    // ------------------------------------------------------ temperature API

    pub fn t_sensor(&self) -> u8 {
        self.t_sensor
    }

    /// Change the temperature sensor; re-enters mode 15 when it is active.
    pub fn set_t_sensor(&mut self, clk: &mut Clock, k: u8) {
        self.t_sensor = k.min(T_NAMES.len() as u8 - 1);
        if self.mode == 15 {
            self.mode = 255;
            self.select(clk, 15);
        }
    }

    /// The ohm null in ohm (0 = off; `ohm_null` field).
    pub fn ohm_null(&self) -> f32 {
        self.ohm_null
    }

    /// OCOMP on / off (the row is written again: the stock tap back).
    /// Region D (the overlay): the app calls it only with `ovl::ok()`, so
    /// `ocomp` is never on without the overlay.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.ocomp")]
    pub fn set_ocomp(&mut self, clk: &mut Clock, on: bool) {
        if self.ocomp == on {
            return;
        }
        self.ocomp = on;
        if self.mode == 10 && !is_ohm600(self.mode, self.range) && !src::active() {
            let r = self.range.clamp(if self.manual { 0 } else { self.ohm_auto_floor() }, 6);
            self.set(clk, 10, r, 300);
        }
    }

    /// One AD1 result in OCOMP (`poll_ohm`): the phase registers written
    /// as `Ocomp` asks (R23 with ENAD1 off first, then back on: AD1
    /// restarts), the compensated code when a pair is complete. The first
    /// conversion after a row write starts the plan (the row's registers
    /// read back as the chip has them; that conversion is dropped). Each conversion feeds the
    /// watchdog: the phases between give no reading.
    /// Region D (the overlay; `ocomp` is on only with it): ohm only, never
    /// during an AD2 stream (the bus is the ISR's then).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.ocomp")]
    pub(super) fn oc_step(&mut self, code: i32, now: u64) -> Option<i32> {
        self.wd_t = now;
        let osr = hy::read1(0x22);
        // The early OSR after a row write (the first 2 s): the stock
        // reading of the row as written, no plan. (Its unchopped
        // conversions gave a first OCOMP reading 0.3 .. 1.6 ohm off, device
        // 8ede470; and `poll_ohm` moves R22 to the steady OSR only on a
        // reading: giving none froze it there, 0653aef.)
        if osr == OSR_EARLY {
            if self.oc.fresh() {
                return Some(code);
            }
            self.oc_write(self.oc.regs_of(ocomp::PH_A));
            self.oc.restart();
            return None;
        }
        if self.oc.fresh() {
            self.oc.begin([hy::read1(0x23), hy::read1(0x24), hy::read1(0x28), hy::read1(0x31)], osr);
            return None;
        }
        let (w, out) = self.oc.step(code, osr);
        if let Some(r) = w {
            self.oc_write(r);
        }
        out
    }

    /// R23 (ENAD1 off), R24, R28, R31, R23 again: AD1 restarts.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.ocomp")]
    pub(super) fn oc_write(&self, [r23, r24, r28, r31]: [u8; 4]) {
        hy::write(0x23, &[r23 & !0x80]);
        hy::write(0x24, &[r24]);
        hy::write(0x28, &[r28]);
        hy::write(0x31, &[r31]);
        hy::write(0x23, &[r23]);
    }

    /// The null cells (ohm, 0 = empty) and the active one (1..3, 0 = off).
    pub fn null_cells(&self) -> ([f32; 3], u8) {
        (self.null_cells, self.null_sel)
    }

    /// Set null cell `k` (0..3; ohm, 0 = empty), 0..OHM_NULL_MAX in whole
    /// mohm (the settings words' unit).
    pub fn set_null_cell(&mut self, k: usize, ohm: f32) {
        let o = if ohm.is_finite() { ohm.fclamp(0.0, OHM_NULL_MAX) } else { 0.0 };
        self.null_cells[k % 3] = (o * 1000.0 + 0.5) as u32 as f32 * 1e-3;
        self.null_pick(self.null_sel);
    }

    /// Make cell `sel` (1..3) the null, 0 = off.
    #[inline(never)] // size
    pub fn null_pick(&mut self, sel: u8) {
        self.null_sel = sel.min(3);
        self.ohm_null = if self.null_sel == 0 { 0.0 } else { self.null_cells[self.null_sel as usize - 1] };
    }

    /// The last ohm reading before the null (ohm; NaN outside ohm).
    pub fn ohm_raw(&self) -> f32 {
        self.ohm_raw
    }

    /// Offset of sensor `k` in C (TC: applied to the cold junction).
    #[inline(never)] // size
    pub fn t_offs(&self, k: u8) -> f32 {
        self.t_offs[k as usize % 7] as f32 * 0.1
    }

    pub fn set_t_offs(&mut self, k: u8, c: f32) {
        self.t_offs[k as usize % 7] = (c.fclamp(-20.0, 20.0) * 10.0 + if c < 0.0 { -0.5 } else { 0.5 }) as i16;
    }

    /// Persisted form: 7 offsets (0.1 C, i16) packed 2 per word.
    pub fn t_offs_raw(&self) -> [i16; 7] {
        self.t_offs
    }

    pub fn set_t_offs_raw(&mut self, o: [i16; 7]) {
        self.t_offs = o.map(|v| v.clamp(-200, 200));
    }

    pub fn ntc_user(&self) -> (f32, f32) {
        self.ntc_user
    }

    pub fn set_ntc_user(&mut self, r25: f32, beta: f32) {
        if r25.is_finite() && beta.is_finite() {
            self.ntc_user = (r25.fclamp(100.0, 10.0e6), beta.fclamp(1000.0, 10_000.0));
        }
    }

    /// Global temperature unit (Settings > Multimeter "Temp unit", SCPI UNIT:TEMP):
    /// deg F instead of deg C for the main reading and the cold junction.
    /// Offsets stay in C (0.1 C steps, a calibration trim).
    pub fn temp_f(&self) -> bool {
        self.t_f
    }

    pub fn set_temp_f(&mut self, f: bool) {
        self.t_f = f;
    }

    /// A deg C value in the display unit: (value, unit).
    #[inline(never)] // size
    pub fn t_disp(&self, c: f32) -> (f32, &'static str) {
        if self.t_f { (c * 1.8 + 32.0, "\u{b0}F") } else { (c, "\u{b0}C") }
    }

    /// Cold junction (HY3131 internal sensor, C incl. the TC offset) and its
    /// age in ms; None before the first thermocouple-mode measurement.
    pub fn t_cj(&self, now: u64) -> Option<(f32, u64)> {
        if self.t_cj_at == 0 { None } else { Some((self.t_cj, now - self.t_cj_at)) }
    }

    /// The external NTC's temperature (power.rs; NaN = none), every 2 s.
    pub fn set_ntc(&mut self, t: f32, now: u64) {
        self.ntc_t = t;
        if t.is_finite() {
            self.ntc_at = now.max(1);
        }
    }

    /// The external NTC's last temperature (C) while it is connected.
    pub fn ntc(&self, now: u64) -> Option<f32> {
        (self.ntc_t.is_finite() && now.wrapping_sub(self.ntc_at) < NTC_MAX_AGE_MS).then_some(self.ntc_t)
    }

    /// The temperature correction's temperature and its age (ms): the NTC
    /// while connected, else the HY3131 sensor's last value.
    pub fn tc_temp(&self, now: u64) -> Option<(f32, u64)> {
        match self.ntc(now) {
            Some(t) => Some((t, now - self.ntc_at)),
            None => self.t_cj(now),
        }
    }

    /// R25 / Beta of a resistive sensor, R0 for an RTD (sensor 1..6).
    pub(super) fn t_params(&self) -> (f32, f32) {
        match self.t_sensor {
            1 => (100.0, 0.0),
            2 => (1000.0, 0.0),
            3 => (10_000.0, 3950.0),
            4 => (10_000.0, 3435.0),
            5 => (100_000.0, 3950.0),
            _ => self.ntc_user,
        }
    }

    /// Entry range of mode 15: TC r0; PT100 r1; PT1000 r2; NTC the lowest of
    /// r2..r6 whose full scale holds R25 (room temperature).
    pub(super) fn t_range0(&self) -> i8 {
        match self.t_sensor {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => {
                let r25 = self.t_params().0;
                (2..6).find(|&r| r25 < 0.95e3 * self.factor() * OHM_DEC[r]).unwrap_or(6) as i8
            }
        }
    }

    /// Resistive sensor excitation estimate: (range, R ohm, I A, P W) from
    /// the range's measured short-circuit current (OHM_ISC, default variant:
    /// the p8clr rows) as Isc * Rref / (Rref + R); inferred (see the
    /// temperature notes). None for the thermocouple and on r6 (no
    /// measured current).
    /// (Not inlined: App::tick calls it every pass, region B.)
    #[inline(never)]
    pub fn t_excitation(&self) -> Option<(i8, f32, f32, f32)> {
        if self.t_sensor == 0 {
            return None;
        }
        let r = self.range.clamp(1, 6);
        let rref = OHM_RREF[r as usize] * 1e3;
        let i = ohm_test_current(r, 0)? * rref / (rref + self.t_res.fmax(0.0));
        Some((r, self.t_res, i, i * i * self.t_res.max(0.0)))
    }

    /// The sensor is read in this function now (the thermocouple's own
    /// phases, or `ts_step` and not held off): the status bar's value is
    /// live, else grey.
    pub fn temp_live(&self) -> bool {
        (self.mode == 15 && self.t_sensor == 0) || ((self.bar_t || self.tc_on) && self.ts_ok() && !self.ts_hv)
    }

    /// The HY3131 sensor read (`ts_step`) can run in this function now.
    pub(super) fn ts_ok(&self) -> bool {
        tc_idx(self.mode, self.range).is_some()
            && !is_ohm600(self.mode, self.range)
            && !self.pw.on
            && !self.acdc
            && !self.cpl_auto
            && !self.am_on()
            && !self.probe
            && self.fuse_job.is_none()
            && !src::active()
            && !hy::streaming()
    }

    /// One poll of the sensor read: true while it runs (no reading). As
    /// poll_temp's phases 0 / 1 (datasheet 33H SAD1I: 11 = TS1N / TS2P,
    /// 10 = TS1P / TS2N; the code difference cancels the sensor's offset),
    /// with the thermocouple row's AD1 setup (`TS_REGS`: the AGND and
    /// reference, 31H / 28H; the rate, R22, 200 ms a result: at the DC
    /// rows' steady 0x17, 400 ms, the result 700 ms after a switch still
    /// straddled it, device: -92 C for 27.2 C). 700 ms after each switch,
    /// as poll_temp; the row's values back, one conversion dropped. 600 Mohm (its
    /// phases write R32) keeps the last value.
    #[inline(never)]
    pub(super) fn ts_step(&mut self, now: u64) -> bool {
        if self.ts_ph == 0 {
            if !self.ts_ok() || self.ts_hv {
                // (looked at again in a second, not every poll)
                self.ts_due = now + 1000;
                return false;
            }
            for (k, &(a, v)) in TS_REGS.iter().enumerate() {
                self.ts_regs[k] = hy::read1(a);
                hy::write(a, &[v]);
            }
            self.deadline = now + 700;
            self.ts_ph = 1;
            return true;
        }
        let Some(c) = self.ad1() else { return true };
        self.wd_t = now;
        match self.ts_ph {
            1 => {
                self.t_code_a = c;
                hy::write(0x33, &[0xAE]);
                self.deadline = now + 700;
            }
            2 => {
                self.t_cj = (self.t_code_a - c) as f32 / 640_000.0 * 314.15 - 289.15 + cal(0x194, 0.0) + self.t_offs(0);
                self.t_cj_at = now.max(1);
                for (k, &(a, _)) in TS_REGS.iter().enumerate().rev() {
                    hy::write(a, &[self.ts_regs[k]]);
                }
                self.deadline = now + 700;
            }
            _ => {
                self.ts_ph = 0;
                self.ts_due = now + TS_EVERY_MS;
                return true;
            }
        }
        self.ts_ph += 1;
        true
    }

    /// The temperature correction of a settled reading (`tc_idx` slot with
    /// a coefficient, a sensor value at most TS_MAX_AGE_MS old). Not
    /// inlined: poll grew by 1.3 KB with it.
    #[inline(never)]
    pub(super) fn tc_apply(&mut self, r: &mut Reading, now: u64) {
        self.sh_apply(r, now);
        let Some(i) = tc_idx(r.mode, r.range).filter(|_| !r.main.ol && !r.acdc && !r.cpl_auto) else { return };
        let k = self.tc_coef[i];
        let Some((t, age)) = self.tc_temp(now).filter(|_| k != 0) else { return };
        if age > TS_MAX_AGE_MS {
            return;
        }
        let f = tc_factor(k, t, self.tc_t0());
        r.main.v *= f;
        r.si *= f;
    }

    /// The 10 A shunt's self-heating correction (every reading while
    /// `tc_on`): the states follow I^2 and (I / 7.5 A)^5 of the A jack (DC /
    /// AC A, mode 7 / 4; 0 in every other function and after a gap of more
    /// than 2 s), the A jack's reading / (1 + ppm 1e-6). Coefficients
    /// tc_coef[TC_SH..] x 0.1: Kf ppm / A^2, fast tau s, Ks ppm, slow tau s.
    pub(super) fn sh_apply(&mut self, r: &mut Reading, now: u64) {
        let dt = now.wrapping_sub(self.sh_t) as f32 * 1e-3;
        self.sh_t = now;
        let a = matches!(r.mode, 4 | 7) && !r.main.ol;
        let i = if a && dt <= 2.0 { r.si.abs() } else { 0.0 };
        let q = i * i;
        let k = core::array::from_fn(|j| self.tc_coef[TC_SH + j] as f32 * 0.1);
        self.sh_x[0] = sh_step(self.sh_x[0], q, dt, k[1]);
        self.sh_x[1] = sh_step(self.sh_x[1], q * q * i * SH_SLOW, dt, k[3]);
        if a {
            let f = 1.0 / (1.0 + sh_ppm(&k, &self.sh_x) * 1e-6);
            r.main.v *= f;
            r.si *= f;
        }
    }

    /// Coefficient of slot `i` in ppm / C (the shunt's, TC_SH.., in their
    /// own units: `sh_apply`).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub fn tc_coef(&self, i: usize) -> f32 {
        self.tc_coef[i.min(TC_N - 1)] as f32 / 10.0
    }

    /// Set slot `i` to `ppm` ppm / C (0.1 steps, +-3000).
    #[inline(never)]
    pub fn set_tc_coef(&mut self, i: usize, ppm: f32) {
        self.tc_coef[i.min(TC_N - 1)] = rnd16(ppm.fclamp(-3000.0, 3000.0) * 10.0);
    }

    /// T0 in C: the temperature the correction is 0 at.
    #[inline(never)] // size
    pub fn tc_t0(&self) -> f32 {
        25.0 + self.tc_t0 as f32 / 100.0
    }

    #[inline(never)]
    pub fn set_tc_t0(&mut self, c: f32) {
        self.tc_t0 = rnd16((c.fclamp(-40.0, 85.0) - 25.0) * 100.0);
    }

    /// The settings record's words (app.rs W_TCOR): the 18 slots, T0 and
    /// on / off.
    /// (Region B: persist_words, every 2 s, also under the AD2 stream.)
    pub fn tc_words(&self) -> [u32; 10] {
        tc_pack(&self.tc_coef, self.tc_t0, self.tc_on, self.bar_t)
    }

    #[inline(never)]
    pub fn set_tc_words(&mut self, w: &[u32]) {
        (self.tc_coef, self.tc_t0, self.tc_on, self.bar_t) = tc_unpack(w);
    }
}
