//! SCPI commands that App runs (app.rs `App`): the multimeter, the limits and
//! statistics, the ranges, the temperature correction, the generator. The
//! main loop's own: host.rs.

use crate::num::F32Ops;
use super::*;

impl App {
    /// The DMM function was changed from outside the app (Bluetooth phone
    /// app, command 06 / Dmm::apply_mode_byte): the common path, as
    /// `press_func` / `select_func` after their Dmm call.
    pub fn host_func_changed(&mut self) {
        self.func_changed();
        self.last_raw = None;
    }

    /// SCPI CONFigure / MEASure / FUNCtion: select stock mode `m` (dmm.rs
    /// Dmm::select: 16 / 17 AC+DC, 32 + k temperature sensor k) as a touch
    /// on the function bar would.
    pub fn select_func(&mut self, clk: &mut Clock, m: u8) {
        if self.is_func(m) {
            return;
        }
        self.dmm.select(clk, m);
        self.func_changed();
        self.last_raw = None;
    }

    /// The present DMM range in SI (scpi::range_si); None outside V / A /
    /// ohm / capacitance / frequency and in the power meter. Region B (not
    /// .cold): CONF? asks it, also while the Wave view streams.
    pub fn range_si(&self) -> Option<f32> {
        if self.dmm.pw.on {
            return None;
        }
        let m = self.dmm.hy_mode();
        let r = if m == 14 { self.dmm.counter_range() as i8 } else { self.dmm.range() };
        crate::scpi::range_si(m, r)
    }

    /// [SENSe:]<f>:RANGe / :RANGe:AUTO / :RESolution, and CONFigure:<f>'s
    /// range part (`f`: the function the header names). There is one range
    /// state, the current function's: a set naming another function is
    /// "Settings conflict"; a query of another one is no error
    /// (RANG:AUTO? 1, RANG? / RES? +9.91E37). A set acts as the MF
    /// range page (Dmm::set_range, REL off); AUTO as the AUTO key (the
    /// meter's own AUTO / AUTO+ choice is kept). A bare VOLTage / CURRent
    /// (`scpi::ANY_CPL`) is that quantity in any coupling, in the power
    /// meter its V / I channel (queries only). Capacitance / frequency:
    /// AUTO or a hold of the present range only. The resolution is the
    /// FR-05 rate: FAST = 60000 counts, MED / SLOW = the +1 digit where the
    /// range has it (Dmm::rate_info). True: a reply.
    #[inline(never)] // .cold (link-native.x): one SCPI command
    pub(super) fn scpi_range(&mut self, clk: &mut Clock, f: u8, op: crate::scpi::Rng, out: &mut crate::scpi::Scpi) -> bool {
        use crate::scpi::{self as s, Rng};
        let query = op.is_query();
        let cur = self.dmm.func();
        // A bare VOLTage / CURRent: the quantity in any coupling.
        let any = f & s::ANY_CPL != 0;
        let f = f & !s::ANY_CPL;
        if matches!(f, 11 | 12 | 15) || f >= 32 {
            out.set_err("Undefined header");
            return false;
        }
        if any && cur == dmm::pw::FUNC && matches!(op, Rng::Query | Rng::AutoQuery) {
            // The power meter's V / I channel (POW:VOLT:RANG? / POW:CURR:RANG?).
            let p = &self.dmm.pw;
            let (auto, v) = if f == 1 { (p.v_auto, dmm::pw::V_LIM[p.vr as usize]) } else { (p.i_auto, dmm::pw::I_LIM[p.ik as usize]) };
            match op {
                Rng::AutoQuery => out.put_bytes(if auto { b"1" } else { b"0" }),
                _ => out.put_f32(v),
            }
            return true;
        }
        let same = if any { s::quantity(f) == s::quantity(cur) } else { s::func_id(f) == s::func_id(cur) };
        let range = self.range_si().filter(|_| same);
        let Some(v) = range else {
            // Another function: a query is no error (as a 34401A answers
            // any function's): RANG:AUTO? 1 (selecting it starts in
            // autorange, Dmm::select / set_sub), RANG? / RES? +9.91E37 (no
            // range until it is selected). A set: "Settings conflict".
            match op {
                Rng::AutoQuery => out.put_bytes(b"1"),
                _ if query => out.put_bytes(s::NAN),
                _ => out.set_err("Settings conflict"),
            }
            return query;
        };
        let cap = cur == 13;
        let fine = self.dmm.rate() != dmm::Rate::Fast && self.dmm.rate_info(self.dmm.rate()).1;
        match op {
            Rng::Query => out.put_f32(v),
            Rng::AutoQuery => out.put_bytes(if self.dmm.is_auto() { b"1" } else { b"0" }),
            // 600 Mohm: its 6000-count step on the range (0.1 Mohm); the
            // reading's decimals follow the value (dmm.rs Ohm600::decimals).
            Rng::ResQuery if dmm::is_ns(self.dmm.hy_mode(), self.dmm.range()) => out.put_f32(1e-11),
            Rng::ResQuery if dmm::is_ohm600(self.dmm.hy_mode(), self.dmm.range()) => out.put_f32(1e5),
            Rng::ResQuery => out.put_f32(s::pow10f(s::step_exp(v, cap) - fine as i32)),
            Rng::Auto if self.dmm.is_auto() => {}
            _ if self.scope.wave_on() => out.set_err("Settings conflict"),
            Rng::Auto => {
                self.dmm.auto_key(clk);
                self.auto_entered(false);
                self.meter.rel_off();
            }
            Rng::Hold => self.dmm.hold_range(true),
            Rng::Value(x) => {
                // MAX: the top item; else the smallest that holds x.
                let items = s::range_items(cur);
                // Ohm MAX: 60 Mohm; 600 Mohm (experimental) only by a value
                // above it.
                let top = items.len().checked_sub(if cur == 10 { 2 } else { 1 });
                let i = if x.is_infinite() { top } else { items.iter().position(|&it| it >= x * 0.9999) };
                match i {
                    _ if cur == 14 => out.set_err("Illegal parameter value"),
                    Some(i) => {
                        self.dmm.set_range(clk, Some(s::range_item_code(cur, i)));
                        self.meter.rel_off();
                    }
                    None => out.set_err("Data out of range"),
                }
            }
            // 600 Mohm: its digits follow the value and its conversions are
            // fixed (dmm.rs Ohm600): a resolution sets nothing.
            Rng::Res(_) if dmm::is_ohm600(self.dmm.hy_mode(), self.dmm.range()) => {}
            Rng::Res(x) => {
                // MAX (inf) or at least the 60000-count step: FAST; MIN, DEF
                // (NaN) or finer: the +1 digit rate.
                let coarse = x >= s::pow10f(s::step_exp(v, cap)) * 0.999;
                let r = if coarse {
                    dmm::Rate::Fast
                } else if self.dmm.rate() == dmm::Rate::Fast {
                    dmm::Rate::Medium
                } else {
                    self.dmm.rate()
                };
                if r != self.dmm.rate() {
                    self.dmm.set_rate(r);
                    self.chart_dirty = true;
                }
            }
        }
        self.redraw |= !query;
        query
    }

    /// CALC:AHOLD ON|OFF / CALC:AHOLD?
    pub fn set_ahold(&mut self, on: bool) {
        self.meter.set_ahold(on);
        self.redraw |= self.view == View::Limits;
    }

    pub fn ahold(&self) -> bool {
        self.meter.ahold
    }

    /// CALC:AVER:MIN? / MAX? / AVER? / SDEV? / COUNt?: (min, max, avg, sd)
    /// in SI of the current function and the sample count; None before a
    /// sample.
    pub fn stats(&self) -> (Option<(f32, f32, f32, f32)>, u32) {
        let s = &self.meter.stats;
        (s.si().map(|(a, b, c)| (a, b, c, s.sd().unwrap_or(0.0))), s.n)
    }

    /// CALC:AVER:CLEar (keeps a running recording session).
    pub fn stats_clear(&mut self) {
        self.meter.stats.clear();
        self.chart_dirty = true;
    }

    /// CALC:AVER:STATe ON|OFF: recording session (no idle shutdown); ON
    /// restarts the statistics as the touch control does.
    pub fn set_stats_rec(&mut self, on: bool) {
        if on && !self.meter.stats.rec {
            self.meter.stats.clear();
        }
        self.meter.stats.rec = on;
        self.chart_dirty = true;
    }

    pub fn stats_rec(&self) -> bool {
        self.meter.stats.rec
    }

    /// CALC:LIM:UPP / LOW <v> (SI) for the current function; None clears
    /// it. Setting a limit turns the check on (as on the touch page).
    pub fn set_limit(&mut self, upper: bool, v: Option<f32>) {
        let l = &mut self.meter.lim[crate::meter::lim_slot(self.dmm.func_shown())];
        let v = v.filter(|x| x.is_finite());
        if upper {
            l.hi = v;
        } else {
            l.lo = v;
        }
        l.on |= v.is_some();
        self.meter.recheck();
        self.redraw |= self.view == View::Limits;
    }

    /// CALC:LIM:UPP? / LOW? (None: not set).
    pub fn limit(&self, upper: bool) -> Option<f32> {
        let l = &self.meter.lim[crate::meter::lim_slot(self.dmm.func_shown())];
        if upper { l.hi } else { l.lo }
    }

    /// CALC:LIM:STATe ON|OFF / ?
    pub fn set_limit_state(&mut self, on: bool) {
        self.meter.lim[crate::meter::lim_slot(self.dmm.func_shown())].on = on;
        self.meter.recheck();
        self.redraw |= self.view == View::Limits;
    }

    pub fn limit_state(&self) -> bool {
        self.meter.lim[crate::meter::lim_slot(self.dmm.func_shown())].on
    }

    /// CALC:LIM:FAIL?: 1 = the displayed value is outside the limits, 0
    /// otherwise (also when no limit applies).
    pub fn limit_fail(&self) -> bool {
        matches!(self.meter.verdict(), crate::meter::V_HI | crate::meter::V_LO)
    }

    /// SCPI temperature / system / statistics-limits commands (scpi.rs
    /// Cmd::Temp* / Sys* / Calc*); None for the scope / generator commands
    /// (every DMM-side variant needs an arm here: the scope path would power
    /// the scope rail for it).
    /// FETC:BURD? / DISP:BURD (doc 3.15), RES:NEG; true = a reply was written.
    #[inline(never)] // .cold (link-native.x): SCPI only
    pub(super) fn burden_scpi(&mut self, cmd: crate::scpi::Cmd, out: &mut crate::scpi::Scpi) -> bool {
        use crate::scpi::Cmd as C;
        match cmd {
            C::DispBurden(Some(b)) => {
                self.dmm.burden_show = b;
                self.redraw |= self.view == View::Settings;
                false
            }
            C::DispBurden(None) => {
                out.put_bytes(if self.dmm.burden_show { b"1" } else { b"0" });
                true
            }
            C::ResNeg(Some(b)) => {
                self.dmm.ohm_neg = b;
                self.redraw |= self.view == View::Settings;
                false
            }
            C::ResNeg(None) => {
                out.put_bytes(if self.dmm.ohm_neg { b"1" } else { b"0" });
                true
            }
            C::ModeRemember(Some(b)) => {
                self.mode_remember = b;
                self.redraw |= self.view == View::Settings;
                false
            }
            C::ModeRemember(None) => {
                out.put_bytes(if self.mode_remember { b"1" } else { b"0" });
                true
            }
            _ => {
                // The latest pre-REL reading of a current function.
                match self.last_raw.as_ref().filter(|r| crate::sentinel::shunt_of(r.mode).is_some() && r.power.is_none()) {
                    Some(r) => match self.dmm.burden_of(r) {
                        Some(v) => out.put_f32(v),
                        None => out.put_bytes(b"+9.90000000E+37"),
                    },
                    None => {
                        out.set_err("Data stale");
                        out.put_bytes(b"+9.90000000E+37");
                    }
                }
                true
            }
        }
    }

    /// DBG:GENTRIG:LAG / DBG:GENTRIG:STAT? / DBG:CH2:LAG (the GEN and CH2
    /// channels' tuning replies): region C (link-native.x), out of
    /// `scpi_dmm`'s frame.
    #[inline(never)]
    pub(super) fn dbg_gen(&mut self, cmd: crate::scpi::Cmd, out: &mut crate::scpi::Scpi) -> bool {
        use crate::scpi::Cmd as C;
        match cmd {
            C::DbgGenLag(Some(ns)) => {
                // ns -> ticks of the 200 MHz timer clock (5 ns).
                crate::scope::set_gen_lag((ns / 5.0) as i32);
                self.scope.refresh();
                false
            }
            C::DbgGenStat => {
                for (i, v) in crate::gen::stats().iter().enumerate() {
                    if i > 0 {
                        out.put_bytes(b",");
                    }
                    out.put_u32(*v);
                }
                true
            }
            C::DbgGenLag(None) => {
                out.put_f32(crate::scope::gen_lag() as f32 * 5.0);
                true
            }
            C::DbgCh2Lag(Some(us)) => {
                crate::scope_ch2::set_lag_us(us as i32);
                self.scope.refresh();
                false
            }
            C::DbgCh2Lag(None) => {
                out.put_f32(crate::scope_ch2::lag_us() as f32);
                true
            }
            _ => false,
        }
    }

    /// The battery is empty (power.rs BAT_CUT): settings kept, off. Region
    /// C (once).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn bat_off(&mut self) -> ! {
        self.persist_now();
        power_off()
    }

    /// RES:OCOM ON|OFF / ? (scpi_dmm): true = a reply was put. Region D:
    /// called with `ovl::ok()` only (without the overlay the header is
    /// unknown).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.ocomp")]
    pub(super) fn scpi_ocomp(&mut self, clk: &mut Clock, v: Option<bool>, out: &mut crate::scpi::Scpi) -> bool {
        match v {
            Some(on) => {
                self.dmm.set_ocomp(clk, on);
                self.redraw = true;
                false
            }
            None => {
                out.put_bytes(if self.dmm.ocomp { b"1" } else { b"0" });
                true
            }
        }
    }

    /// The TCORrection commands (scpi_dmm): true = a reply was put. Region
    /// C, as their parser (scpi.rs tcor_cmd) already is.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn scpi_tcor(&mut self, cmd: crate::scpi::Cmd, out: &mut crate::scpi::Scpi, now: u64) -> bool {
        use crate::scpi::Cmd as C;
        match cmd {
            C::Tcor(Some(on)) => {
                self.dmm.tc_on = on;
                false
            }
            C::Tcor(None) => {
                out.put_bytes(if self.dmm.tc_on { b"1" } else { b"0" });
                true
            }
            C::TcorCoef(i, Some(p)) => {
                self.dmm.set_tc_coef(i as usize, p);
                false
            }
            C::TcorCoef(i, None) => {
                out.put_f32(self.dmm.tc_coef(i as usize));
                true
            }
            C::TcorT0(Some(c)) => {
                self.dmm.set_tc_t0(c);
                false
            }
            C::TcorT0(None) => {
                out.put_f32(self.dmm.tc_t0());
                true
            }
            C::TcorTemp => {
                match self.dmm.tc_temp(now) {
                    Some((t, age)) => {
                        out.put_f32(t);
                        out.put_bytes(b",");
                        out.put_f32(age as f32 / 1000.0);
                    }
                    None => out.put_bytes(b"+9.90000000E+37"),
                }
                true
            }
            C::TcorNtc => {
                match self.dmm.ntc(now) {
                    Some(t) => out.put_f32(t),
                    None => out.put_bytes(b"+9.90000000E+37"),
                }
                true
            }
            C::TcorAll => {
                out.put_bytes(if self.dmm.tc_on { b"1," } else { b"0," });
                out.put_f32(self.dmm.tc_t0());
                for i in 0..crate::dmm::TC_N {
                    out.put_bytes(b",");
                    out.put_f32(self.dmm.tc_coef(i));
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn scpi_dmm(&mut self, clk: &mut Clock, cmd: crate::scpi::Cmd, out: &mut crate::scpi::Scpi) -> Option<bool> {
        use crate::scpi::Cmd as C;
        let k = self.dmm.t_sensor();
        let now = clk.now_ms();
        let r = match cmd {
            C::TempSensor(Some(k)) => {
                if k != self.dmm.t_sensor() {
                    self.dmm.set_t_sensor(clk, k);
                    self.func_changed();
                    self.last_raw = None;
                }
                false
            }
            C::TempSensor(None) => {
                out.put_bytes(dmm::T_NAMES[k as usize].as_bytes());
                true
            }
            C::TempOffs(Some(v)) => {
                self.dmm.set_t_offs(k, v);
                false
            }
            C::TempOffs(None) => {
                out.put_f32(self.dmm.t_offs(k));
                true
            }
            C::TempNtc(Some((r25, b))) => {
                self.dmm.set_ntc_user(r25, b);
                false
            }
            C::TempNtc(None) => {
                let (r25, b) = self.dmm.ntc_user();
                out.put_f32(r25);
                out.put_bytes(b",");
                out.put_f32(b);
                true
            }
            C::TempExc => match self.dmm.t_excitation() {
                Some((r, ohm, i, p)) => {
                    for (j, v) in [r as f32, ohm, i, p].iter().enumerate() {
                        if j > 0 {
                            out.put_bytes(b",");
                        }
                        out.put_f32(*v);
                    }
                    true
                }
                None => {
                    out.set_err("Settings conflict");
                    false
                }
            },
            c @ (C::Tcor(_) | C::TcorCoef(..) | C::TcorT0(_) | C::TcorTemp | C::TcorNtc | C::TcorAll) => self.scpi_tcor(c, out, now),
            C::ResOcomp(v) if crate::ovl::ok() => self.scpi_ocomp(clk, v, out),
            C::TempUnit(Some(f)) => {
                self.set_temp_f(f);
                false
            }
            C::TempUnit(None) => {
                out.put_bytes(if self.dmm.temp_f() { b"F" } else { b"C" });
                true
            }
            C::TempCj => {
                match self.dmm.t_cj(now) {
                    Some((t, age)) => {
                        let t = self.dmm.t_disp(t).0;
                        // Fresh only while the thermocouple mode cycles (one
                        // CJ phase every ~2.2 s).
                        if !(self.dmm.mode() == 15 && k == 0 && !self.dmm.suspended()) {
                            out.set_err("Data stale");
                        }
                        out.put_f32(t);
                        out.put_bytes(b",");
                        out.put_f32(age as f32 / 1000.0);
                    }
                    None => {
                        out.set_err("Data stale");
                        out.put_bytes(b"+9.90000000E+37");
                    }
                }
                true
            }
            C::SysTemp => {
                out.put_f32(self.dmm.t_disp(self.power.mcu_t).0);
                true
            }
            C::ConfQuery if self.dmm.pw.on => {
                out.note_asked(self.dmm.func());
                self.pw_conf(out);
                true
            }
            C::ConfQuery if self.scope.wave_on() => {
                // The Wave view pauses the DMM poll: `meter.live()` is the
                // reading from before it (device d8e249d: "VOLT:AC +6" on
                // 200 mV/div = AC mV 600 mV). The streamed row's format
                // instead (dmm.rs poll_ac's unit / decimals).
                let r = self.dmm.range().max(0) as u8;
                // DC V / DC mV (1 / 3) stream since E7: their DC rows' format
                // (dmm.rs poll_dcv; 33b44bd answered "VOLT +6E-04" = uA).
                let (unit, dec) = match self.dmm.hy_mode() {
                    0 | 1 => ("V", 4 - r.min(3)),
                    2 | 3 => ("mV", 3 - r.min(1)),
                    4 => ("A", 4 - r.min(1)),
                    5 => ("mA", 3 - r.min(1)),
                    _ => ("\u{b5}A", 2 - r.min(1)),
                };
                out.put_conf_fmt(self.dmm.func(), self.range_si(), Some((unit, dec, false)));
                true
            }
            C::ConfQuery => {
                out.put_conf(self.dmm.func(), self.range_si(), self.meter.live());
                true
            }
            C::Range(f, op) => self.scpi_range(clk, f, op, out),
            C::Conf(f, rng, res) => {
                self.select_func(clk, f);
                if !matches!(f, 11 | 12) {
                    self.scpi_range(clk, f, rng, out);
                }
                if let Some(v) = res {
                    self.scpi_range(clk, f, crate::scpi::Rng::Res(v), out);
                }
                self.prov_follow();
                false
            }
            C::Pow(c) => self.pw_scpi(clk, c, out),
            C::SysRail(Some(b)) => {
                self.set_rails_both(b, clk);
                self.redraw |= self.view == View::Settings;
                false
            }
            C::SysRail(None) => {
                out.put_bytes(if self.rails_both { b"BOTH" } else { b"AUTO" });
                true
            }
            C::SysRailState => {
                out.put_bytes(if self.scope.dmm_rail() { b"1," } else { b"0," });
                out.put_bytes(if self.scope.powered() { b"1" } else { b"0" });
                for n in self.dmm.wd_n {
                    out.put_bytes(b",");
                    out.put_u32(n as u32);
                }
                true
            }
            C::CalcAhold(Some(on)) => {
                self.set_ahold(on);
                false
            }
            C::CalcAhold(None) => {
                out.put_bytes(if self.ahold() { b"1" } else { b"0" });
                true
            }
            C::CalcAver(k) => {
                let (v, n) = self.stats();
                match (k, v) {
                    (3, _) => crate::put_u32(out, n),
                    (_, Some((min, max, avg, sd))) => out.put_f32([min, max, avg, sd, sd][k.min(4) as usize]),
                    (_, None) => {
                        out.set_err("Data stale");
                        out.put_bytes(b"+9.90000000E+37");
                    }
                }
                true
            }
            C::CalcAverClear => {
                self.stats_clear();
                false
            }
            C::CalcAverState(Some(on)) => {
                self.set_stats_rec(on);
                false
            }
            C::CalcAverState(None) => {
                out.put_bytes(if self.stats_rec() { b"1" } else { b"0" });
                true
            }
            C::CalcLim(k, Some(v)) => {
                self.set_limit(k == 1, Some(v));
                false
            }
            C::CalcLim(k, None) => {
                match self.limit(k == 1) {
                    Some(v) => out.put_f32(v),
                    None => out.put_bytes(b"+9.90000000E+37"),
                }
                true
            }
            C::CalcLimClear => {
                self.set_limit(false, None);
                self.set_limit(true, None);
                false
            }
            C::CalcLimState(Some(on)) => {
                self.set_limit_state(on);
                false
            }
            C::CalcLimState(None) => {
                out.put_bytes(if self.limit_state() { b"1" } else { b"0" });
                true
            }
            C::CalcLimFail => {
                out.put_bytes(if self.limit_fail() { b"1" } else { b"0" });
                true
            }
            // FR-05 conversion rate / display smoothing.
            C::SensRate(Some(i)) => {
                if let Some(r) = dmm::Rate::from_u8(i) {
                    self.dmm.set_rate(r);
                }
                self.redraw |= self.view == View::Settings;
                self.chart_dirty = true;
                false
            }
            C::SensRate(None) => {
                out.put_bytes(dmm::RATE_NAMES[self.dmm.rate() as usize].as_bytes());
                true
            }
            C::Coup(amp) => {
                let b = if amp { Button::Amp } else { Button::Volt };
                let t: &[u8] = if self.dmm.button() != b {
                    b"DC"
                } else {
                    match self.dmm.sub() {
                        0 => b"DC",
                        1 => b"AC",
                        2 => b"ACDC",
                        _ if matches!(self.dmm.shown_mode(), 0 | 2 | 4..=6) => b"AUTO,AC",
                        _ => b"AUTO,DC",
                    }
                };
                out.put_bytes(t);
                true
            }
            C::SensRatePer => {
                out.put_f32(self.dmm.reading_period_ms() as f32 / 1000.0);
                true
            }
            C::CalcSmoState(Some(on)) => {
                if on != (self.meter.smoothing() != Smooth::Off) {
                    self.meter.set_smoothing(if on { Smooth::Low } else { Smooth::Off });
                }
                self.redraw |= self.view == View::Settings;
                false
            }
            C::CalcSmoState(None) => {
                out.put_bytes(if self.meter.smoothing() != Smooth::Off { b"1" } else { b"0" });
                true
            }
            C::CalcSmoResp(Some(l)) => {
                self.meter.set_smoothing(Smooth::from_u8(l).unwrap_or(Smooth::Low));
                self.redraw |= self.view == View::Settings;
                false
            }
            C::CalcSmoResp(None) => {
                out.put_bytes(if self.meter.smoothing() == Smooth::High { b"SLOW" } else { b"FAST" });
                true
            }
            C::DbgPinch(Some(m)) => {
                scope_page::set_pinch_mode(m);
                false
            }
            C::DbgPinch(None) => {
                crate::put_u32(out, scope_page::pinch_mode() as u32);
                true
            }
            C::DbgReadout => {
                // Emulator tests (ohmhunt, autowaittest, switchtest): what
                // the DMM readout draws now, whatever the view.
                match self.shown_reading() {
                    Some(r) => {
                        out.put_bytes(if !r.prov { b"F," } else if r.main.v.is_nan() { b"P," } else { b"G," });
                        out.put_bytes(r.main.unit.as_bytes());
                        out.put_bytes(b",");
                        if r.main.v.is_nan() && !r.main.ol {
                            out.put_bytes(b"NAN");
                        } else {
                            out.put_reading(&r);
                        }
                    }
                    None => out.put_bytes(b"N,,NAN"),
                }
                out.put_bytes(b",");
                crate::put_u32(out, self.meter.hold_state() as u32);
                // The status bar's range label as drawn (ui.rs: the shown
                // reading's flags).
                out.put_bytes(match self.shown_reading() {
                    Some(r) if !r.auto => b",MANU",
                    Some(r) if r.auto_plus => b",AUTO+",
                    Some(_) => b",AUTO",
                    None => b",",
                });
                true
            }
            C::DbgView => {
                // <view>,<settings section 1..6>,<wave view on>,<trend chart
                // ms/div> (emulator tests: where a DBG:KEY / DBG:TAP landed;
                // settingstest.py).
                out.put_bytes(ui::view_name(self.view).as_bytes());
                out.put_bytes(b",");
                crate::put_u32(out, self.set_tab as u32 + 1);
                out.put_bytes(if self.scope.wave_on() { b",1," } else { b",0," });
                crate::put_u32(out, self.chart_rate as u32 * 160);
                true
            }
            C::DbgGest => {
                // n;target,axis,delta,ms;... oldest first.
                crate::put_u32(out, self.gest_n as u32);
                for &(t, a, d, ms) in &self.gest_log[..self.gest_n] {
                    out.put_bytes(b";");
                    crate::put_u32(out, t as u32);
                    out.put_bytes(if a == 1 { b",V," } else { b",H," });
                    if d < 0 {
                        out.put_bytes(b"-");
                    }
                    crate::put_u32(out, d.unsigned_abs() as u32);
                    out.put_bytes(b",");
                    crate::put_u32(out, ms as u32);
                }
                // Positions now: trigger position (px), trigger row, CH1 pos.
                out.put_bytes(b"|POS ");
                for (k, v) in [self.scope.s.hpos, self.scope.s.trig_row, self.scope.s.pos].into_iter().enumerate() {
                    if k > 0 {
                        out.put_bytes(b",");
                    }
                    if v < 0 {
                        out.put_bytes(b"-");
                    }
                    crate::put_u32(out, v.unsigned_abs());
                }
                // The last AUTO-set's decisions (scope_page.rs autoset_log).
                out.put_bytes(b"|AUTO");
                scope_page::autoset_log(out);
                true
            }
            C::SysFuse(true) => {
                self.dmm.fuse_start(clk);
                self.func_changed();
                false
            }
            C::SysFuse(false) => {
                use crate::sentinel::FuseRes as F;
                let mut b = [0u8; 16];
                let (t, v) = match self.dmm.fuse_state() {
                    F::Idle => ("IDLE", None),
                    F::Busy => ("BUSY", None),
                    F::Ok(r) => ("OK,", Some(r)),
                    F::Open => ("OPEN", None),
                    F::Odd(r) => ("FAIL,", Some(r)),
                    F::NoReading => ("FAIL,NONE", None),
                };
                out.put_bytes(t.as_bytes());
                if let Some(r) = v {
                    out.put_bytes(crate::dmm::format(&mut b, r, 2).as_bytes());
                }
                true
            }
            C::StatQuesCond => {
                out.put_u32(crate::sentinel::ques_bits(self.dmm.sent.alert) as u32);
                true
            }
            C::SysAlert => {
                out.put_bytes(self.dmm.sent.alert.name().as_bytes());
                true
            }
            C::SysAlertEnable(Some(m)) => {
                self.dmm.set_alert_mask(clk, m);
                false
            }
            C::SysAlertEnable(None) => {
                out.put_u32(self.dmm.alert_mask() as u32);
                true
            }
            C::DbgSentVar(Some(v)) => {
                self.dmm.set_sent_variant(clk, v);
                false
            }
            C::DbgSentVar(None) => {
                out.put_u32(crate::sentinel::variant() as u32);
                true
            }
            C::SysAlarm(Some(m)) => {
                self.alarm_mode = m.min(2);
                self.redraw |= self.view == View::Settings;
                false
            }
            C::SysAlarm(None) => {
                out.put_bytes(crate::danger::SCPI_NAMES[self.alarm_mode.min(2) as usize].as_bytes());
                true
            }
            C::SysBeepVol(Some(v)) => {
                self.volume = v.min(100);
                self.redraw |= self.view == View::Settings;
                false
            }
            C::SysBeepVol(None) => {
                out.put_u32(self.volume as u32);
                true
            }
            C::DbgAlarm => {
                let a = &self.alarm;
                for (i, v) in [a.sounding() as u32, a.silenced() as u32, a.events, self.alarm_mode as u32].into_iter().enumerate() {
                    if i > 0 {
                        out.put_bytes(b",");
                    }
                    out.put_u32(v);
                }
                true
            }
            #[cfg(feature = "dbg-src")]
            C::DbgSrc(Some(r)) => {
                match self.dmm.src_req(clk, r) {
                    Ok(()) => self.host_func_changed(),
                    Err(e) => out.set_err(e),
                }
                false
            }
            #[cfg(feature = "dbg-src")]
            C::DbgSrc(None) => {
                self.dmm.src_text(out);
                true
            }
            #[cfg(not(feature = "dbg-src"))]
            C::DbgSrc(_) => false,
            #[cfg(feature = "dbg-sent")]
            C::DbgSentReg => {
                let mut b = [0u8; 72];
                let n = self.dmm.reg_text(&mut b);
                out.put_bytes(&b[..n]);
                true
            }
            C::DbgSentPrec(Some(ms)) => {
                self.dmm.precond_ms = ms;
                false
            }
            C::DbgSentPrec(None) => {
                out.put_u32(self.dmm.precond_ms as u32);
                true
            }
            c @ (C::DbgGenLag(_) | C::DbgGenStat | C::DbgCh2Lag(_)) => self.dbg_gen(c, out),
            C::DbgSentLog => {
                let s = &self.dmm.sent;
                out.put_u32(s.log_n);
                for (a, k, t) in s.log() {
                    out.put_bytes(b";");
                    out.put_bytes(a.name().as_bytes());
                    out.put_bytes(b",");
                    out.put_bytes(k.name().as_bytes());
                    out.put_bytes(b",");
                    out.put_u32(*t);
                }
                true
            }
            #[cfg(feature = "dbg-sent")]
            C::DbgSent => {
                let mut b = [0u8; 96];
                let n = self.dmm.sent.diag_text(&mut b);
                out.put_bytes(&b[..n]);
                true
            }
            #[cfg_attr(not(feature = "acdc-meth"), allow(unused_variables))]
            C::DbgAm(op, k, v) => {
                match op {
                    // METH / STAT / ZERO / R0 (the parser makes no 0..6
                    // without the feature `acdc-meth`).
                    #[cfg(feature = "acdc-meth")]
                    0 => self.dmm.am_set_meth(clk, k),
                    #[cfg(feature = "acdc-meth")]
                    1 => out.put_bytes(&[b'A' + self.dmm.am.meth]),
                    #[cfg(feature = "acdc-meth")]
                    2 => {
                        for (i, x) in self.dmm.am_stat().iter().enumerate() {
                            if i > 0 {
                                out.put_bytes(b",");
                            }
                            if matches!(i, 0..=3 | 6..=8 | 16 | 18) {
                                out.put_u32(*x as u32);
                            } else {
                                out.put_f32(*x);
                            }
                        }
                    }
                    #[cfg(feature = "acdc-meth")]
                    3 => self.dmm.am_set_zero(k, v),
                    #[cfg(feature = "acdc-meth")]
                    4 => {
                        let (ok, fixed, c) = self.dmm.am_zero();
                        out.put_u32(ok as u32);
                        out.put_bytes(b",");
                        out.put_u32(fixed as u32);
                        for (i, x) in c.iter().enumerate() {
                            out.put_bytes(if i == 0 { b";" } else { b"," });
                            out.put_f32(*x);
                        }
                    }
                    #[cfg(feature = "acdc-meth")]
                    5 => self.dmm.am.r0 = k,
                    7 => self.dmm.set_range(clk, Some(k)),
                    // DBG:ACDC:TRACE (the parser makes no 8 / 9 without the
                    // feature `acdc-trace`).
                    #[cfg(feature = "acdc-trace")]
                    8 => {
                        let mut b = [0u8; 500];
                        let n = self.dmm.tr.text(k as usize, &mut b, 500);
                        out.put_bytes(&b[..n]);
                    }
                    #[cfg(feature = "acdc-trace")]
                    9 => self.dmm.tr.arm(k),
                    #[cfg(feature = "acdc-meth")]
                    6 => out.put_u32(self.dmm.am.r0 as u32),
                    _ => {}
                }
                matches!(op, 1 | 2 | 4 | 6 | 8)
            }
            #[cfg(feature = "dbg-acdc")]
            C::DbgAcdc => {
                let mut b = [0u8; 400];
                let n = self.dmm.acdc_diag_text(&mut b);
                out.put_bytes(&b[..n]);
                true
            }
            _ => return None,
        };
        Some(r)
    }

    /// SOUR:AM|FM:* (the generator's modulation, gen::Mod; one of AM / FM
    /// at a time): set `g` (None, the caller applies it) or reply (Some).
    #[inline(never)] // .cold (link-native.x): one SCPI command
    pub(super) fn scpi_gen_mod(&self, cmd: crate::scpi::Cmd, g: &mut gen::Settings, out: &mut crate::scpi::Scpi) -> Option<()> {
        use crate::scpi::Cmd as C;
        match cmd {
            C::GenModState(k, Some(on)) => {
                let m = gen::Mod::ALL[k as usize % 3];
                if on {
                    g.modu = m;
                } else if g.modu == m {
                    g.modu = gen::Mod::Off;
                }
                None
            }
            C::GenModState(k, None) => {
                out.put_bytes(if g.modu == gen::Mod::ALL[k as usize % 3] { b"1" } else { b"0" });
                Some(())
            }
            C::GenModFreq(Some(f)) => {
                g.mod_hz = f;
                None
            }
            C::GenModFreq(None) => {
                // The actual one while modulated (carrier / K), else the set.
                let o = &self.gen.out;
                out.put_f32(if o.mod_hz > 0.0 { o.mod_hz } else { g.mod_hz });
                Some(())
            }
            C::GenAmDepth(Some(d)) => {
                g.am_depth = d.fclamp(0.0, 100.0) as u8;
                None
            }
            C::GenAmDepth(None) => {
                out.put_f32(g.am_depth as f32);
                Some(())
            }
            C::GenFmDev(Some(d)) => {
                g.fm_dev_hz = d;
                None
            }
            C::GenFmDev(None) => {
                // The deviation used while FM runs (limited around the
                // carrier), else the set one.
                let o = &self.gen.out;
                out.put_f32(if o.fm_dev > 0.0 { o.fm_dev } else { g.fm_dev_hz });
                Some(())
            }
            _ => None,
        }
    }

    /// SCPI scope / generator command. Writes the reply (if any) to `out` and
    /// returns true when there is one. Never inlined into main.rs `run`
    /// (one call site: LLVM may otherwise fold its ~10 KB into the hot loop's
    /// function, region B).
    #[inline(never)]
    pub fn scpi(&mut self, clk: &mut Clock, cmd: crate::scpi::Cmd, out: &mut crate::scpi::Scpi) -> bool {
        use crate::scpi::Cmd as C;
        if matches!(cmd, C::FetchBurden | C::DispBurden(_) | C::ResNeg(_) | C::ModeRemember(_)) {
            return self.burden_scpi(cmd, out);
        }
        if let Some(r) = self.scpi_dmm(clk, cmd, out) {
            return r;
        }
        let now = clk.now_ms();
        let mut g = self.gen.s;
        let mut sc = self.scope.s;
        let scope_cmd =
            !matches!(
                cmd,
                C::GenFunc(_)
                    | C::GenFreq(_)
                    | C::GenVolt(_)
                    | C::GenOffs(_)
                    | C::GenDuty(_)
                    | C::GenOut(_)
                    | C::GenModState(..)
                    | C::GenModFreq(_)
                    | C::GenAmDepth(_)
                    | C::GenFmDev(_)
                    | C::DiagDac
                    | C::DiagPwm
            );
        if self.scope.wave_on() && matches!(cmd, C::ChScale(Some(_)) | C::ChCoup(Some(_)) | C::DbgHwTrig(..) | C::DbgAdc(..)) {
            // MCX-only settings (front-end range, coupling, comparator):
            // leave the wave view. Timebase, trigger, RUN / STOP and the
            // queries (:MEAS?, :WAV:DATA?) act on the wave view.
            self.wave_close(clk, true);
            sc = self.scope.s;
        }
        if scope_cmd && !self.scope.powered() {
            self.host_scope = true;
            self.update_rails(clk);
        }
        let sc0 = sc;
        let reply = match cmd {
            C::GenFunc(Some(w)) => {
                g.wave = Wave::ALL[w as usize % 4];
                None
            }
            C::GenFunc(None) => {
                out.put_bytes(match g.wave {
                    Wave::Sine => b"SIN",
                    Wave::Square => b"SQU",
                    Wave::Triangle => b"TRI",
                    Wave::Ramp => b"RAMP",
                });
                Some(())
            }
            C::GenFreq(Some(f)) => {
                // Stored as set (clamped 1 Hz .. 10 MHz); the output snaps it.
                g.freq_hz = gen::clamp_freq(f.fmax(1.0).fmin(gen::F_MAX as f32) as u32);
                None
            }
            C::GenFreq(None) => {
                // The frequency actually output: the set value clamped to
                // the wave's limit and quantised (UF-14 / UF-15).
                out.put_f32(self.gen.actual_hz());
                Some(())
            }
            C::GenVolt(Some(v)) => {
                g = g.with_amp(v);
                None
            }
            // FR-28: NaN = AUTO (stock 0..Vpp).
            C::GenOffs(Some(o)) => {
                g = g.with_offset(Some(o));
                None
            }
            C::GenOffs(None) => {
                out.put_f32(g.offset_v.unwrap_or(g.amp_v / 2.0));
                Some(())
            }
            C::GenVolt(None) => {
                out.put_f32(g.amp_v);
                Some(())
            }
            C::GenDuty(Some(d)) => {
                g.duty = (d.fclamp(0.0, 100.0) * 100.0) as u16;
                None
            }
            C::GenDuty(None) => {
                // Effective (quantised) duty, as the generator page shows.
                out.put_f32(self.gen.out.duty_pct());
                Some(())
            }
            C::GenOut(Some(on)) => {
                g.on = on;
                None
            }
            C::GenOut(None) => {
                out.put_bytes(if g.on { b"1" } else { b"0" });
                Some(())
            }
            // Modulation (gen::Mod): App::scpi_gen_mod (region C).
            C::GenModState(..) | C::GenModFreq(_) | C::GenAmDepth(_) | C::GenFmDev(_) => self.scpi_gen_mod(cmd, &mut g, out),
            C::TimScale(Some(t)) => {
                sc.tb = scope::SDIV
                    .iter()
                    .position(|&d| d >= t * 0.999)
                    .unwrap_or(scope::TB_MAX)
                    .clamp(scope::TB_MIN, scope::TB_MAX);
                None
            }
            C::TimScale(None) => {
                out.put_f32(scope::SDIV[sc.tb]);
                Some(())
            }
            C::ChScale(Some(v)) => {
                // V/div at the probe tip (as the screen label), like TRIG:LEV.
                // 5 / 2 mV/div: range 0's digital zoom (scope::VSTEPS).
                sc.set_vidx(scope::VSTEPS.iter().position(|&d| d * sc.probe >= v * 0.999).unwrap_or(scope::VIDX_MAX));
                None
            }
            C::ChScale(None) => {
                out.put_f32(self.scope.vdiv());
                Some(())
            }
            C::ChCoup(Some(ac)) => {
                sc.ac = ac;
                None
            }
            C::ChCoup(None) => {
                out.put_bytes(if sc.ac { b"AC" } else { b"DC" });
                Some(())
            }
            C::TrigLevel(Some(v)) => {
                // Volts at the probe tip, as TRIG:LEV? answers (probe
                // applied), kept as given: the row was the one below the
                // value (truncated), up to a row off, and an off-screen
                // level became the edge row's volts (#80).
                sc.trig_row = self.scope.set_trig_volts(v);
                None
            }
            C::TrigLevel(None) => {
                out.put_f32(self.scope.trig_volts());
                Some(())
            }
            C::TrigSlope(Some(r)) => {
                sc.rising = r;
                None
            }
            C::TrigSlope(None) => {
                out.put_bytes(if sc.rising { b"POS" } else { b"NEG" });
                Some(())
            }
            C::TrigSweep(Some(m)) => {
                sc.mode = [scope::TrigMode::Auto, scope::TrigMode::Normal, scope::TrigMode::Single][m as usize % 3];
                None
            }
            C::TrigSweep(None) => {
                out.put_bytes(match sc.mode {
                    scope::TrigMode::Auto => b"AUTO",
                    scope::TrigMode::Normal => b"NORM",
                    scope::TrigMode::Single => b"SING",
                });
                Some(())
            }
            C::TrigSource(Some(t)) => {
                sc.tsrc = t.min(scope::TSRC_CH2);
                None
            }
            C::TrigSource(None) => {
                out.put_bytes(match sc.tsrc {
                    scope::TSRC_GEN => b"GEN",
                    scope::TSRC_CH2 => b"CHAN2",
                    _ => b"CHAN1",
                });
                Some(())
            }
            C::GenScale(Some(v)) => {
                // The nearest V/div at or above v (as CHAN1:SCAL).
                let i = crate::scope_ui::VDIV_VAL.iter().position(|&d| d >= v * 0.999).unwrap_or(crate::scope_ui::VDIV_VAL.len() - 1);
                self.gen_vdiv_set(i as u8);
                None
            }
            C::GenScale(None) => {
                out.put_f32(crate::scope_ui::VDIV_VAL[self.gen_vdiv_idx() as usize]);
                Some(())
            }
            C::GenDisp(Some(on)) => {
                self.gen_trace_set(on, now);
                sc = self.scope.s;
                None
            }
            C::GenDisp(None) => {
                out.put_bytes(if self.scope.gen_trace { b"1" } else { b"0" });
                Some(())
            }
            C::Run => {
                sc.run = true;
                self.scope.run_on();
                None
            }
            C::Stop => {
                sc.run = false;
                None
            }
            C::Single => {
                sc.mode = scope::TrigMode::Single;
                sc.run = true;
                None
            }
            C::Meas(k) => {
                out.put_f32(self.meas[k as usize % 4]);
                Some(())
            }
            C::WavData => {
                // SCReen + BYTE (the default); the other forms are blocks
                // built by main.rs (scope_wav::data).
                out.put_bytes(b"#3400");
                let mut w = [0u8; 400];
                for (b, c) in w.iter_mut().zip(crate::scope_wav::screen().iter()) {
                    *b = (*c >> 2) as u8;
                }
                out.put_bytes(&w);
                Some(())
            }
            C::WavPoints(Some(n)) => {
                self.wav_points = n;
                None
            }
            C::WavFormat(Some(w)) => {
                self.wav_word = w;
                None
            }
            C::WavPoints(None) | C::WavFormat(None) | C::TrigStatus | C::AcqSrate | C::ChOffs(None) => {
                crate::scope_wav::query(self, cmd, out);
                Some(())
            }
            C::ChOffs(Some(v)) => {
                // Volts added to the signal (Rigol / libscopehal): the
                // centre row shows -v (Scope::v_centre = pos * 4 V/div / 141).
                sc.pos = crate::scope_wav::offset_pos(v, self.scope.vdiv());
                None
            }
            C::Digitize => {
                sc.run = true;
                None
            }
            C::DiagDac => {
                // min,max (V, 3.0 V reference), mid crossings, window (s)
                let (lo, hi, cross, cyc) = self.power.sample(4, 512);
                out.put_f32(lo as f32 * 3.0 / 4096.0);
                out.put_bytes(b",");
                out.put_f32(hi as f32 * 3.0 / 4096.0);
                out.put_bytes(b",");
                out.put_f32(cross as f32);
                out.put_bytes(b",");
                out.put_f32(cyc as f32 / 200e6);
                Some(())
            }
            C::DiagPwm => {
                // PB14 rising edges over 2 ms (tight loop on GPIOB->IDR), and
                // the PB12 output-path select level.
                let idr = 0x4002_0410 as *const u32;
                let cyc = || unsafe { core::ptr::read_volatile(0xE000_1004 as *const u32) };
                let t0 = cyc();
                let mut last = false;
                let mut edges = 0u32;
                while cyc().wrapping_sub(t0) < 400_000 {
                    let v = unsafe { core::ptr::read_volatile(idr) } & (1 << 14) != 0;
                    if v && !last {
                        edges += 1;
                    }
                    last = v;
                }
                let pb12 = unsafe { core::ptr::read_volatile(idr) } & (1 << 12) != 0;
                out.put_f32(edges as f32 / 0.002);
                out.put_bytes(if pb12 { b",PB12=1" } else { b",PB12=0" });
                Some(())
            }
            // The converter above 50 MS/s (adcscan.rs); a scope command: its
            // rail is on.
            C::DbgAdc(op, r, t) => {
                use crate::scope::adcscan as adc;
                if op == 0 {
                    let t = adc::timing();
                    crate::put_u32(out, if adc::on() { 66 } else { 50 });
                    for v in [t.duty, t.tick, t.fifo as u32] {
                        out.put_bytes(b",");
                        crate::put_u32(out, v);
                    }
                    Some(())
                } else {
                    if op == 1 {
                        adc::set(r == 66, (t != 0).then_some(adc::Timing { duty: t >> 8, tick: t >> 4 & 15, fifo: t & 15 != 0 }));
                    } else {
                        self.scope.adc_scan(r, &mut |b, v| {
                            out.put_bytes(b);
                            if let Some(v) = v {
                                crate::put_u32(out, v);
                            }
                        });
                    }
                    let s = self.scope.s;
                    self.scope.apply(s, now);
                    (op == 2).then_some(())
                }
            }
            // Comparator trigger (hwtrig.rs, ../docs/history/hwtrig-integration.md H8);
            // a scope command: the scope rail is on for it (calibration).
            C::DbgHwTrig(op, on) => {
                let hw = &mut self.scope.hw;
                let put_i = |out: &mut crate::scpi::Scpi, v: i64| {
                    if v < 0 {
                        out.put_bytes(b"-");
                    }
                    crate::put_u32(out, v.unsigned_abs().min(u32::MAX as u64) as u32);
                };
                match op {
                    0 => {
                        let d = hw.debug();
                        let (mr, mf) = (hw.map(true), hw.map(false));
                        for (i, v) in d.iter().chain([hw.enabled() as u32, hw.available() as u32].iter()).enumerate() {
                            if i > 0 {
                                out.put_bytes(b",");
                            }
                            crate::put_u32(out, *v);
                        }
                        for v in [mr.0, mr.1, mf.0, mf.1] {
                            out.put_bytes(b",");
                            out.put_f32(v);
                        }
                        out.put_bytes(b",");
                        crate::put_u32(out, hw.post_ticks());
                        Some(())
                    }
                    1 => {
                        hw.set_enabled(on);
                        None
                    }
                    2 => {
                        match self.scope.hw_calibrate(now, clk) {
                            Ok(r) => {
                                let f = r.flip;
                                for (i, v) in [f[0][0], f[0][1], f[1][0], f[1][1]].iter().enumerate() {
                                    if i > 0 {
                                        out.put_bytes(b",");
                                    }
                                    crate::put_u32(out, *v as u32);
                                }
                                for v in [r.map[0].0, r.map[0].1, r.map[1].0, r.map[1].1, r.hyst, r.slope, r.codes[0], r.codes[1]] {
                                    out.put_bytes(b",");
                                    out.put_f32(v);
                                }
                            }
                            Err(e) => out.put_bytes(match e {
                                crate::hwtrig::CalError::NoComparator => b"NoComparator",
                                crate::hwtrig::CalError::NoFlip => b"NoFlip",
                                crate::hwtrig::CalError::OffsetNoEffect => b"OffsetNoEffect",
                                crate::hwtrig::CalError::Slope => b"Slope",
                            }),
                        }
                        Some(())
                    }
                    3 => {
                        let st = hw.stats;
                        crate::put_u32(out, st.hits);
                        out.put_bytes(b",");
                        crate::put_u32(out, st.misses);
                        for v in [st.delta_last, st.delta_min, st.delta_max] {
                            out.put_bytes(b",");
                            put_i(out, v as i64);
                        }
                        out.put_bytes(b",");
                        out.put_f32(if st.hits > 0 { st.delta_sum as f32 / st.hits as f32 } else { 0.0 });
                        for v in crate::scope::scope_fast::stats() {
                            out.put_bytes(b",");
                            crate::put_u32(out, v);
                        }
                        Some(())
                    }
                    _ => {
                        hw.reset_stats();
                        crate::scope::scope_fast::reset_stats();
                        None
                    }
                }
            }
            C::WavPre => {
                crate::scope_wav::preamble(self, out);
                Some(())
            }
            _ => None, // DMM / system commands: scpi_dmm
        };
        if matches!(cmd, C::DiagDac | C::DiagPwm) {
        } else if !scope_cmd && reply.is_none() {
            // Settings only: a query (OUTP?, SOUR:FREQ? ...) re-applied the
            // generator (stop_outputs + restart: a glitch on a running output)
            // and ran Gen::apply, region C code: device 519fb8a, OUTP? polled
            // during a 38400 S/s disk session = late 25, max_lat 21.1 us at
            // lat_pc Gen::apply, 29 samples lost in 10 s.
            self.gen_set(g);
        } else if !matches!(cmd, C::Meas(_) | C::WavData | C::WavPre | C::DbgHwTrig(..) | C::DbgAdc(..) | C::WavPoints(_) | C::WavFormat(_))
            && reply.is_none()
        {
            self.scope_set(sc, now);
            if self.sp_on() && self.sp.popup != crate::scope_ui::Popup::None && self.scope.s != sc0 {
                // A popup is open (#82): the page again with it (the graph
                // around its box, then the popup), so the top bar, the panel
                // and the popup's own values show the host's change now,
                // not when the popup closes.
                self.redraw = true;
            }
            if matches!(cmd, C::Digitize) {
                // After apply (a run change clears it): the acquisition it
                // restarted is the one that ends the run.
                self.scope.one_shot = true;
            }
        }
        reply.is_some()
    }
}
