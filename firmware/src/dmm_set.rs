//! The multimeter's settings (dmm.rs `Dmm`): the function, the range, the rate,
//! REL / HOLD and the buttons, and the HY3131 configuration they give.

use super::*;

impl Dmm {
    /// The lowest range of the ohm autorange: r0 (60 ohm) with the default
    /// variant, r1 (600 ohm) with the "ON" one. r0 always drives the default
    /// variant's 0.90 mA (`write_config`), so the autorange stays out of it
    /// when the user chose the 0.28 mA test current; a manual 60 ohm still
    /// works (at 0.90 mA). The stock autorange never goes below r1.
    pub(super) fn ohm_auto_floor(&self) -> i8 {
        if self.ohm_var == 1 { 1 } else { 0 }
    }

    /// Restore m+6 / m+7 / m+8 (settings): only the values the UI / BT can
    /// set (V, A: 1 = AUTO+, 3 = AUTO; ohm variant 0 / 1); anything else
    /// keeps the default. Takes effect with the next `select`.
    pub fn set_auto_flags(&mut self, v: u8, a: u8, ohm: u8) {
        if matches!(v, 1 | 3) {
            self.v_auto = v;
        }
        if matches!(a, 1 | 3) {
            self.a_auto = a;
        }
        if ohm <= 1 {
            self.ohm_var = ohm;
        }
    }

    /// UF-21: the V autorange is the mV-first AUTO (stock default, `v_auto`
    /// 3) and V is measured in auto range: the UI shows MV_AUTO_WARN (Range
    /// page / status line). AUTO+ (1, the opendm40 default) never warns.
    pub fn mv_auto_warn(&self) -> bool {
        self.button() == Button::Volt && !self.manual && self.v_auto == 3
    }

    // ------------------------------------------------- FR-05 rate / timing

    pub fn rate(&self) -> Rate {
        self.rate
    }

    /// Set the conversion rate (see the FR-05 table). Takes effect with the
    /// next conversion: the code window restarts and `osr` / `poll_ohm`
    /// write the new steady OSR; no settle, no function restart.
    pub fn set_rate(&mut self, r: Rate) {
        if r != self.rate {
            self.rate = r;
            self.avg.reset();
            self.t_rd = None;
            self.period_ms = 0.0;
        }
    }

    /// What `rate` gives in the current function and range: (code window
    /// in conversions, 1 = none; the +1 digit is shown). See the FR-05 and
    /// +1 digit tables (`rate_window`).
    pub fn rate_info(&self, rate: Rate) -> (usize, bool) {
        rate_window(rate, self.acdc, self.mode, self.range)
    }

    /// The extra digit can appear now (`ext_possible`; not in the power
    /// meter).
    pub fn ext_possible(&self) -> bool {
        !self.pw.on && !self.cpl_auto && ext_possible(self.rate, self.acdc, self.mode, self.range)
    }

    /// AD1 conversion period of `rate` in the current function, ms
    /// (`rate_period`).
    pub fn rate_period_ms(&self, rate: Rate) -> u32 {
        rate_period(rate, self.mode)
    }

    /// The rate setting changes something in the current function (DC V /
    /// mV / A, ohm; not AC+DC): the UI can grey the row out otherwise.
    pub fn rate_applies(&self) -> bool {
        // 600 Mohm runs its own fixed 200 ms conversions.
        !self.acdc && matches!(self.mode, 1 | 3 | 7..=10) && !is_ohm600(self.mode, self.range)
    }

    /// Measured mean interval between readings (ms, EMA over the last few;
    /// intervals across a function / range / rate change or a dropped
    /// conversion are not counted). 0 until two readings were seen. Use for "x readings/s" in the UI and SCPI.
    pub fn reading_period_ms(&self) -> u32 {
        // Capacitance ramp ranges: a new value every poll (cc1728f4), so
        // the measured interval is the rate.
        self.period_ms as u32
    }

    /// The AD1 R22 of the rate: DC V / mV / A (`dc_r22`), ohm in range.
    pub(super) fn steady_osr(&self) -> u8 {
        if self.dc_rated() {
            self.dc_r22()
        } else if self.rate == Rate::Fast {
            R22_MED
        } else {
            OSR_SLOW
        }
    }

    /// DC V / mV / A outside AC+DC: the rate's R22 goes out in the row
    /// (`write_config`), so no R22 write follows a row write (R22_DROP).
    pub(super) fn dc_rated(&self) -> bool {
        !self.acdc && matches!(self.mode, 1 | 3 | 7..=9)
    }

    /// The rate's R22 in DC V / mV / A (the FR-05 table).
    pub(super) fn dc_r22(&self) -> u8 {
        match self.rate {
            Rate::Fast => fastvos::R22_FAST,
            Rate::Medium => R22_MED,
            Rate::Slow => OSR_SLOW,
        }
    }

    /// DC V / mV / A: a rate changed since the row (`set_rate`) is written
    /// after the next conversion (an OSR change restarts AD1).
    pub(super) fn dc_rate_osr(&mut self) {
        let want = self.dc_r22();
        if self.r22 != want {
            hy::write(0x22, &[want]);
            self.r22 = want;
            self.avg_skip = true;
            self.r22_dropping();
            if let (fastvos::R22_FAST, Some(k)) = (want, Fast::path(self.mode, self.range)) {
                self.fast.start(k, self.t_poll);
            }
        }
    }

    /// FAST (R22_FAST) in DC V / mV / A: the conversion with the converter
    /// offset and the unchopped gain taken out (fastvos.rs), and the
    /// refresh's AD1CHOP switches; None: a conversion mixed by one. Else
    /// the code as it is.
    pub(super) fn fast_code(&mut self, ad1: i32) -> Option<i32> {
        if self.r22 != fastvos::R22_FAST || !self.dc_rated() {
            return Some(ad1);
        }
        let (o, w) = self.fast.conv(ad1, self.t_poll, fastvos::THR);
        if let Some(r) = w {
            hy::write(0x22, &[r]);
        }
        match o {
            // Not a reading: the interval across it is not counted either,
            // so the readings/s (`reading_period_ms`, the rate chip) stays
            // the conversion rate (with the gap, one dropped conversion
            // read 125 ms and the chip "8.0/s" .. "8.8/s" for ~1 s after
            // each refresh: device check of 0.2.1, emulator rateprobe).
            fastvos::Out::Drop => {
                self.t_rd = None;
                None
            }
            fastvos::Out::Code(c) => Some((c + if c < 0.0 { -0.5 } else { 0.5 }) as i32),
        }
    }

    /// FAST's offset refreshes this session: (used, rejected, VOS in codes
    /// on the current path, AD1 conversion period in ms: EMA over every
    /// conversion, dropped ones included) (DBG:FAST?).
    /// DBG:CAP?: range, manual, phase (0 oscillator, 1 discharge, 2 ramp),
    /// oscillator frequency (EMA), shown C (uF), the last poll's V, dV, dt,
    /// median dV, per-poll C, oscillator C (`cap_dbg`), ramp class, samples,
    /// comparator, polls without a ramp, up count, no final value yet (1),
    /// same-range restarts (`cap_swaps`), the discharge experiment's mode
    /// in force, its node voltage read (V), the discharge's estimate (uF),
    /// the experiment's fall-backs to mode 0.
    #[cfg_attr(target_os = "none", link_section = ".cold")]
    pub fn cap_info(&self) -> [f32; 22] {
        let r = &self.ramp;
        let ph = if self.range < 5 { 0.0 } else if r.discharging { 1.0 } else { 2.0 };
        let d = &self.cap_dbg;
        [
            self.range as f32, self.manual as u8 as f32, ph, self.f_cap, self.cap_c,
            d[0], d[1], d[2], d[3], d[4], d[5],
            r.class as f32, r.n as f32, r.cmp.map_or(-1.0, |c| c as u8 as f32), self.cap_idle as f32,
            self.cap_cnt_up as f32, if self.ramp.first { 1.0 } else { 0.0 }, self.cap_swaps as f32,
            self.cap_dis_on as f32, if self.cap_dis_v0.is_nan() { 9.91e37 } else { self.cap_dis_v0 }, self.cap_dis_c, self.cap_dis_abort as f32,
        ]
    }

    pub fn fast_info(&self) -> (u32, u32, f32, f32) {
        (self.fast.used, self.fast.rejected, self.fast.vos(), self.conv_ms)
    }

    // ---------------------------------------------------------------- setup

    /// FUN_08012c30: quiesce, relays, 22 config bytes, INTE = 0.
    pub(super) fn write_config(&mut self, clk: &mut Clock) {
        if self.pw.on {
            return self.pw_write_config(clk);
        }
        // AC+DC method B / C (acdcm.rs): the step's row, no sentinel.
        let am = self.am_on();
        if am {
            self.am_mode();
        }
        let m = self.mode;
        let r = self.range.max(0) as usize;
        let cfg: &[u8; hy::CFG_LEN] = match m {
            0 => &CFG_F0[r.min(3)],
            1 => &CFG_F1[r.min(3)],
            2 => &CFG_F2[r.min(1)],
            3 => &CFG_F3[r.min(1)],
            4 => &CFG_F4[r.min(1)],
            5 | 6 => &CFG_F5_6[r.min(1)],
            7 => &CFG_F7[r.min(1)],
            8 | 9 => &CFG_F8_9[r.min(1)],
            // r0 (60 ohm) always with the higher-current default variant.
            10 => {
                if r >= OHM600 as usize {
                    self.o6.restart();
                    &OHM600_ROW
                } else if r == 0 { &OHM_R0_ROW } else if self.ohm_var == 1 { &CFG_F10_P8SET[r.min(6)] } else { &CFG_F10_P8CLR[r.min(6)] }
            }
            11 => &CFG_F11[0],
            12 => &CFG_F12[0],
            13 => {
                if r == 7 { &CFG_F13_R7 } else { &CFG_F13[r.min(6)] }
            }
            14 => &CFG_F14[0],
            _ if self.t_sensor != 0 => &CFG_F10_P8CLR[r.clamp(1, 6)],
            _ => &CFG_F15[0],
        };
        // DBG:SRC (dbgsrc_dmm.rs): its row in place of the stock one.
        let src_row = src::row(m, r);
        let cfg = src_row.as_ref().unwrap_or(cfg);
        self.avg.reset();
        self.oc.restart();
        self.t_rd = None;
        self.t_conv = None;
        self.ac_over_until = 0;
        // A sensor read in progress ends: the new row puts R33 back.
        self.ts_ph = 0;
        let pa = if matches!(m, 0 | 1 | 4..=9) { 0 } else { 1 };
        let pre = self.precond_ms != 0
            && self.a_blind
            && matches!(m, 7..=9)
            && !am
            && self.func() != self.sent_mode
            && self.sent.mask & sentinel::M_VJACK != 0
            && self.fuse_job.is_none();
        if pre {
            self.precondition(clk);
        } else if m == 15 && self.t_sensor == 0 {
            self.a_blind = false;
        } else if pa == 1 || (m == 1 && r > 0) {
            self.a_blind = true;
        }
        hy::quiesce();
        if self.pa_now == Some(1) && pa == 0 && !pre {
            self.ohm_exit_t = Some(clk.now_ms());
        }
        // AC+DC: the stock pulses the relay on every FUN_08012c30 call, so
        // every phase switch has this 10 ms pause (AD1 / AD2 off) between the
        // quiesce and the new row (ACDC_RELAY_PULSE).
        if self.pa_now != Some(pa) || (ACDC_RELAY_PULSE && self.acdc) {
            relay_pa(clk, pa);
            self.pa_now = Some(pa);
        }
        // A-jack protection (doc 4.8): a current function ends the latch
        // (its own shunt switching / OVERLOAD take over); while latched the
        // other functions keep the A jack on the 10 mohm shunt.
        if matches!(m, 4..=9) && self.aprot.take().is_some() {
            self.sent.set_aprot(clk.now_ms(), false);
        }
        relay_pe(match m {
            4 | 7 => 0,
            5 | 8 => 1,
            _ if self.aprot.is_some() => 0,
            _ => 2,
        });
        pc7(m == 14);
        // Misconnect sentinel: the stock row with the idle comparator / AD1
        // pointed at the A-jack shunt (or the V tap in DC A), sentinel.rs.
        let mask = if self.fuse_job.is_some() || src_row.is_some() { 0 } else { self.sent.mask };
        let (row, kind) = if am { (self.am_row(cfg), Kind::Off) } else { sentinel::sentinel_row(m, r as u8, self.acdc, mask, cfg) };
        // The comparator rows' negative leg (sentinel NEGATIVE LEG): AD2 on
        // PB1 (not ohm 600 Mohm: its phases write R32 whole).
        let neg = !am && !is_ohm600(m, self.range) && sentinel::neg_leg(m, r as u8, self.acdc, kind, sentinel::variant());
        let row = if neg { sentinel::neg_row(&row) } else { row };
        // The probe (PB2) over the comparator rows after a hit, and while
        // latched in every DC V / mV / ohm / temperature row (OP2 / AD2 are
        // unused there; DC V 60 V+ has no comparator but the probe fits).
        // Ohm / the resistive temperature sensors: the same entry carries the
        // jack check's row instead (sentinel JACK CHECK), never for A-PROT.
        let probe_ok = self.probe_ok();
        let jack = self.jack_mode();
        self.probe = probe_ok && ((self.probe && kind == Kind::CmpA) || (self.aprot.is_some() && !jack));
        let row = if !self.probe {
            row
        } else if jack {
            sentinel::jack_row(&row)
        } else {
            sentinel::probe_row(&row)
        };
        // FR-05: DC V / mV / A at the rate's R22 from the row on. A row at
        // the R22 the chip runs does not restart AD1, and its decimation
        // filter keeps samples of the old divider tap (the VET_* device
        // case: two quick autorange steps at one OSR read 0.77 V for 1 V);
        // with every DC row at one R22 that is every range step, so such a
        // row enables AD1 last: ENAD1 0 -> 1 restarts it (emulator
        // autorangetest from 1000 V: 0.84 V without).
        let mut row = row;
        let dc_rows = self.dc_rated() && !am && src_row.is_none();
        if dc_rows {
            row[2] = self.dc_r22();
        }
        let restart = dc_rows && row[2] == self.r22 && row[3] & 0x80 != 0;
        self.jwin = 0;
        if sentinel::ad1_last(kind, &row) || ((self.probe || am || restart) && row[3] & 0x80 != 0) {
            let mut c = row;
            c[3] &= !0x80;
            hy::configure(&c);
            hy::write(0x23, &[row[3]]);
        } else {
            hy::configure(&row);
        }
        // A row with the counter on (R20 ENCTR): preset the gate. ENCTR
        // 0 -> 1 alone starts it from CTA<23:8> as the last gate left it
        // (~0 after its overflow; 0 after a POR): a ~3.4 s gate. AC+DC is
        // left alone (its phases keep the stock's 350 ms restarts).
        let ctr = row[0] & 0x02 != 0 && !self.acdc;
        if ctr {
            ctr_restart(row[0]);
        }
        self.freq.fresh = ctr;
        self.freq.hf_ok = false;
        self.r22 = row[2];
        if let (true, Some(k)) = (self.r22 == fastvos::R22_FAST && self.dc_rated(), Fast::path(m, self.range)) {
            self.fast.start(k, clk.now_ms());
        }
        self.r29 = row[9];
        self.r21 = (row[1], cfg[1]);
        self.chk.copy_from_slice(&row[CHK_AT..CHK_AT + 8]);
        if tr::ON && self.tr.on != 0 {
            let h = tr::hash16(&row);
            self.tr_ev(clk.now_ms(), tr::K_ROW, h as i32, self.dc_val, 0);
        }
        // The sentinel's history belongs to the function (AC+DC: both
        // phases, `func`), so a phase switch or a range change keeps it.
        let key = self.func();
        let fresh = self.sent_mode != key;
        self.sent_mode = key;
        self.pk_t = clk.now_ms();
        self.pkh_due = 0;
        self.sent_arm = true;
        self.probe_settle = self.probe;
        self.probe_glitch = 0;
        self.sent.configured(kind, clk.now_ms(), fresh);
        self.sent.neg = neg;
        self.sent.neg_vok = true;
        self.sent.neg_thr = if m == 1 { sentinel::PK2_NEG_THR_DCV } else { sentinel::PK2_NEG_THR };
        self.sent.hi_only = kind == Kind::CmpA && row[1] == sentinel::R21_DCV_PB1 && cfg[1] != row[1];
        self.sent.blank(clk.now_ms(), sentinel::BLANK_ROW_MS);
        // Leaving the ohm network into a V-JACK? comparator row (sentinel::OHM_EXIT_*).
        // Every row within OHM_EXIT_MAX_MS of it (DC A, its range steps, the
        // AC+DC / AUTO phases): the windows count from the exit.
        let now = clk.now_ms();
        self.sent.ohm_exit(self.ohm_exit_t.filter(|&t| kind == Kind::CmpV && now < t + sentinel::OHM_EXIT_MAX_MS));
        // Ohm / temperature: A-JACK needs the V side's word (sentinel V_GATE).
        // AC mV: its own result says how far beyond the range the input is
        // (sentinel MV_DRV_K), a block late (MV_VGATE_LAG_MS). AC+DC mV: the
        // AC phase is that row and its sentinel; both phases share the run
        // and the AC phase's verdict (doc 4.13). Plain DC mV: its own result
        // over the range (the readout's OL) = driven, also for A-PROT
        // (sentinel V_HF_KHZ: a 66 kHz signal on V-COM).
        let mv = self.mode == 2 || (self.acdc && self.mode == 3);
        let dcmv = self.mode == 3 && !self.acdc;
        // Continuity / diode: V_GATE on OL (`CLOSED_HOLD_MS`).
        self.sent.vgate = matches!(self.mode, 10 | 11 | 12 | 15) || mv || dcmv;
        self.closed_t = 0;
        self.sent.vlag = if mv {
            sentinel::MV_VGATE_LAG_MS
        } else if dcmv {
            sentinel::DCMV_VGATE_LAG_MS
        } else if matches!(self.mode, 11 | 12) {
            CLOSED_VGATE_LAG_MS
        } else {
            0
        };
        // The jack check (sentinel JACK CHECK): ohm, continuity, the
        // resistive temperature sensors.
        self.sent.jchk = !self.acdc && (matches!(self.mode, 10 | 11) || (self.mode == 15 && self.t_sensor != 0));
        self.sent.bridge = self.acdc;
        // A-JACK evidence a driven V-COM can fake (sentinel `soft`): the
        // ohm-network rows (ohm, continuity, diode, capacitance, the
        // resistive temperature sensors' ohm rows); frequency (its PB1
        // follows the input path; its thresholds sit 1.3-2 x over the V-side
        // levels measured, PK_DC_THR / PK_DC_NEG_THR).
        self.sent.soft = matches!(self.mode, 10..=14) || (self.mode == 15 && self.t_sensor != 0);
        self.sent.pk_dc = self.mode == 14;
        // DC? / AC? hints (doc 4.4): AC V alternates AD1 between PB1 - PB3
        // and the V tap, DC V 6 V alternates the comparator between PB1 and
        // SENSE, one 100 ms window each (`poll`, `poll_ac`).
        self.sent.alt = self.sent.mask & sentinel::M_HINTS != 0
            && sentinel::variant() & sentinel::VAR_HINTS_OFF == 0
            && !self.acdc
            && matches!((m, kind, r), (0, Kind::PeakA, _) | (1, Kind::CmpA, 0));
        if m == 15 && self.t_sensor != 0 {
            // Resistive sensor: the stock in-range ohm OSR (32768) for a quiet
            // reading; the range is fixed, so no fast open-circuit switching.
            hy::write(0x22, &[0x17]);
            self.r22 = 0x17;
        }
        // AC+DC DC phase: at the row's OSR 8192 (see ACDC_STOCK_OSR); every
        // result after the settle deadline is used, none dropped
        // (stock/re/docs/history/acdc-stock-vs-opendm40.md 8.2).
        if !ACDC_STOCK_OSR && self.acdc && matches!(m, 1 | 3 | 7..=9) {
            hy::write(0x22, &[0x17]);
            self.r22 = 0x17;
        }
        // AC+DC diagnostic: log the RMS results of an AC phase (plain AC V:
        // every 4 results as one entry, for comparison).
        self.diag_on = matches!(m, 0 | 2 | 4..=6) && (self.acdc || m == 0);
        if self.diag_on {
            self.diag_k = self.diag_k.wrapping_add(1);
            self.diag[self.diag_k as usize % ACDC_DIAG_N] = AcPhaseDiag::EMPTY;
            self.diag_t = clk.now_ms();
            self.diag_ctr = 0;
        }
    }

    /// AC+DC diagnostic: the last AC phases (oldest first) and the number of
    /// AC phases started so far. The entry for the running phase may hold
    /// fewer than its 4 (V) / 3 (mV, A) results.
    #[cfg_attr(not(feature = "dbg-acdc"), allow(dead_code))]
    pub fn acdc_diag(&self) -> (u32, [AcPhaseDiag; ACDC_DIAG_N]) {
        let mut d = [AcPhaseDiag::EMPTY; ACDC_DIAG_N];
        let n = (self.diag_k as usize).min(ACDC_DIAG_N);
        for (i, e) in d.iter_mut().take(n).enumerate() {
            *e = self.diag[(self.diag_k as usize + 1 + i + ACDC_DIAG_N - n) % ACDC_DIAG_N];
        }
        (self.diag_k, d)
    }

    /// `acdc_diag` as text for a debug query:
    /// `phases;late:sq/lpf/dcp/dt/intf,...;...` (oldest phase first, dcp with
    /// 4 decimals in the phase's unit, dt ms since the previous result, intf
    /// hex with a `*` when the frequency counter was restarted since the
    /// previous result), e.g. `41;2:9926/183/0.0891/802/1a,...`. Plain AC V
    /// logs every 4 results as one entry. Returns the length used; the
    /// oldest phases are left out when `buf` is too small.
    #[inline(never)] // .cold (link-native.x): DBG reply
    #[cfg_attr(not(feature = "dbg-acdc"), allow(dead_code))]
    pub fn acdc_diag_text(&self, buf: &mut [u8]) -> usize {
        fn put(buf: &mut [u8], at: &mut usize, b: &[u8]) -> bool {
            let ok = *at + b.len() <= buf.len();
            if ok {
                buf[*at..*at + b.len()].copy_from_slice(b);
                *at += b.len();
            }
            ok
        }
        fn num(buf: &mut [u8], at: &mut usize, v: f32, dec: u8) -> bool {
            let mut t = [0u8; 16];
            put(buf, at, format(&mut t, v, dec).as_bytes())
        }
        fn hex(buf: &mut [u8], at: &mut usize, v: u16) -> bool {
            const H: &[u8; 16] = b"0123456789abcdef";
            let b = (v & 0xFF) as usize;
            put(buf, at, &[H[b >> 4], H[b & 15]]) && (v & 0x100 == 0 || put(buf, at, b"*"))
        }
        let (k, d) = self.acdc_diag();
        let n = d.iter().filter(|e| e.n > 0).count();
        for skip in 0..=n {
            let mut at = 0;
            let mut ok = num(buf, &mut at, k as f32, 0);
            for e in d.iter().filter(|e| e.n > 0).skip(skip) {
                ok = ok && put(buf, &mut at, b";") && num(buf, &mut at, e.late_ms as f32, 0) && put(buf, &mut at, b":");
                for j in 0..e.n as usize {
                    ok = ok
                        && (j == 0 || put(buf, &mut at, b","))
                        && num(buf, &mut at, e.sq[j] as f32, 0)
                        && put(buf, &mut at, b"/")
                        && num(buf, &mut at, e.lpf[j] as f32, 0)
                        && put(buf, &mut at, b"/")
                        && num(buf, &mut at, e.dcp[j].clamp(-1e9, 1e9), 4)
                        && put(buf, &mut at, b"/")
                        && num(buf, &mut at, e.dt[j] as f32, 0)
                        && put(buf, &mut at, b"/")
                        && hex(buf, &mut at, e.fl[j]);
                }
            }
            if ok {
                return at;
            }
        }
        0
    }

    pub(super) fn set(&mut self, clk: &mut Clock, mode: u8, range: i8, settle: u64) {
        self.cap_disp = None;
        let changed_mode = mode != self.mode || self.pw.on;
        let old = (self.mode, self.range);
        // The R22 (AD1 OSR) the chip runs now (R22_DROP).
        let r22_was = hy::read1(0x22);
        self.pw_leave();
        self.mode = mode;
        self.range = range;
        self.write_config(clk);
        // A function / range change: hits before it say nothing about the
        // new row (sentinel::Sentinel::new_run; an alert in force stays).
        self.sent.new_run();
        let now = clk.now_ms();
        self.deadline = now + settle;
        self.acv_vet = false;
        if changed_mode {
            self.entry = now;
            self.reset_values();
            if !matches!(mode, 0 | 2) {
                self.mv_clip = 0.0;
            }
        } else if old != (mode, range) && !self.acdc && !self.cpl_auto {
            // A plain range step: the AC filters must not carry the other
            // range's value (device d2aff22: AC A 10 A -> 60 mA read 1 %
            // of the 10 A value first, the EMA's 0.99 step).
            self.f_ac = 0.0;
            self.f_lpf = 0.0;
            self.ac_raw = 0.0;
            self.ac_seed = true;
            self.ac_lead = if mode > 2 { 0 } else { 2 };
            self.acv_vet = mode == 0;
        }
        self.ac_settle_start(now, old);
        self.vet_start(old);
        self.r22_drop = if r22_was != self.r22 { R22_DROP_N } else { 0 };
        self.row_t = now;
        self.over_prev = false;
        self.aca_vet_t = now.max(1);
        self.aca_prev = f32::NAN;
        self.ohm_prev = f32::NAN;
        self.ohm_ok = false;
        self.ohm_agreed = false;
        self.ohm_t0 = now;
        self.ohm_down_r = -1;
        self.ohm_blk_r = -1;
        self.down_t = 0;
        self.tr_ev(now, tr::K_SET, (old.0 as i32) << 8 | old.1 as u8 as i32, settle as f32, 0);
    }

    /// AC+DC parts known since the last reset (`acdc_known`).
    pub(crate) fn parts_known(&mut self) -> u8 {
        self.acdc_known |= self.acdc_seen;
        self.acdc_known
    }

    /// Step down on this DC result (`want`)? Plain DC: at once; AC+DC: once
    /// the DC results asked for it for ACDC_DOWN_MS in a row, and only with
    /// the AC part known since the reset (`acdc_down_ok`).
    /// Plain DC V / mV autorange in one step (`chain_settle`) on the chain
    /// 60 mV, 600 mV, 6, 60, 600, 1000 V (`v_auto` bit 0 lets mV go up into
    /// V, bit 1 V down into mV, as the single steps). `v`: the magnitude in
    /// V; `clip`: AD1 at its rail, the value unknown: up to the top, the
    /// next conversion picks the range down from there. Settles as the
    /// single steps: 250 ms, V -> mV 450, mV -> V 350.
    pub(super) fn dcv_jump(&mut self, clk: &mut Clock, v: f32, up: bool, clip: bool) {
        let f = self.factor();
        let lims = [f * 0.01, f * 0.1, f, f * 10.0, f * 100.0, (f * 1000.0).min(1000.0)];
        let (m, r) = (self.mode, self.range.max(0) as usize);
        let cur = if m == 3 { r.min(1) } else { 2 + r.min(3) };
        let lo = if cur < 2 || self.v_auto & 2 != 0 { 0 } else { 2 };
        let top = if cur < 2 && self.v_auto & 1 == 0 { 1 } else { 5 };
        let to = if !up {
            chain_settle(v, cur, &lims, lo, cur, self.over())
        } else if clip {
            top
        } else {
            chain_settle(v, cur, &lims, cur, top, self.over())
        };
        if to == cur {
            return;
        }
        let (nm, nr) = if to < 2 { (3, to) } else { (1, to - 2) };
        let settle = match (m, nm) {
            (1, 3) => 450,
            (3, 1) => 350,
            _ => 250,
        };
        self.set(clk, nm, nr as i8, settle);
    }

    /// Plain DC A down in one step on the chain 600 uA, 6 mA (uA shunt), 60,
    /// 600 mA (mA shunt), 6, 10 A (`a_auto` 3 down to uA, else mA), only
    /// onto a shunt the OVERLOAD latch allows (`ovl_allows`). Up stays the
    /// single step (r0 -> r1; a shunt's top over is OVERLOAD's hop to 6 A).
    pub(super) fn dca_down(&mut self, clk: &mut Clock, a: f32) {
        let f = self.factor();
        let lims = [f * 1e-4, f * 1e-3, f * 1e-2, f * 0.1, f, (f * 10.0).min(10.0)];
        let (m, r) = (self.mode, self.range.max(0) as usize);
        let cur = (9 - m.clamp(7, 9)) as usize * 2 + r.min(1);
        let lo = if self.a_auto == 3 { 0 } else { 2 };
        let mut to = chain_settle(a, cur, &lims, lo.min(cur), cur, self.over());
        // (unit u = 2 - to / 2: 0 A, 1 mA, 2 uA)
        while to < cur && !self.ovl_allows(2 - (to / 2) as u8) {
            to += 1;
        }
        if to == cur {
            return;
        }
        let nm = 9 - (to / 2) as u8;
        self.set(clk, nm, (to % 2) as i8, if nm == m { 250 } else { 350 });
    }

    pub(super) fn acdc_down(&mut self, now: u64, want: bool) -> bool {
        if !self.acdc {
            return want;
        }
        if !acdc_down_ok(self.parts_known(), 1) || !want {
            self.down_t = 0;
            return false;
        }
        if self.down_t == 0 {
            self.down_t = now.max(1);
        }
        now - self.down_t >= ACDC_DOWN_MS
    }

    /// AC+DC trace event (acdctr.rs) with the vetting / phase state; a DC
    /// conversion (`K_DC`) also reads the row back when the trace asks.
    pub(super) fn tr_ev(&mut self, now: u64, k: u8, ad1: i32, val: f32, fl: u8) {
        if !self.acdc || !self.tr.live() {
            return;
        }
        let mut e = TrEnt {
            t: now as u32,
            k,
            mode: self.mode,
            range: self.range,
            r22: self.r22,
            r22c: 0,
            r24c: 0,
            r32c: 0,
            vl: self.vet_left,
            vh: self.vet_held,
            pn: self.phase_n,
            seen: self.acdc_seen,
            fl,
            hash: 0,
            ad1,
            val,
        };
        if self.tr.on == 2 && k == tr::K_DC {
            let mut b = [0u8; hy::CFG_LEN];
            hy::read(hy::R_CFG, &mut b);
            e.r22c = b[2];
            e.r24c = b[4];
            e.r32c = b[18];
            e.hash = tr::hash16(&b);
        }
        self.tr.push(e);
    }

    /// A range or function change from `old` (mode, range; AC+DC: either
    /// phase of it): vet the next DC conversions (VET_*), and READ? / FETCh?
    /// have no reading until the first one of the new range.
    pub(super) fn vet_start(&mut self, old: (u8, i8)) {
        if (dc_mode_of(old.0), old.1) != (dc_mode_of(self.mode), self.range) {
            self.vet_left = if self.acdc { VET_N_ACDC } else { VET_N };
            self.vet_held = 0;
            self.vet_prev = i32::MIN;
            self.rd_pending = true;
        }
    }

    /// Vet one DC conversion (`vet_start`): true = use it.
    pub(super) fn vet_ad1(&mut self, ad1: i32) -> bool {
        if self.vet_left == 0 || self.am_on() {
            return true;
        }
        let p = self.vet_prev;
        self.vet_prev = ad1;
        if p != i32::MIN && (ad1 - p).abs() <= VET_FLOOR.max(p.abs() / VET_DIV) {
            self.vet_left -= 1;
            return true;
        }
        self.vet_held += 1;
        if self.vet_held > VET_HELD_MAX {
            self.vet_left = 0;
            return true;
        }
        false
    }

    /// A range or function change happened and no reading of it came yet:
    /// READ? / FETCh? answer +9.91E37 ("no reading") rather than the last
    /// reading from before it (main.rs; device decaf60: READ? held a
    /// transient of 3.39 V for 5 s through an AC+DC range step).
    pub fn reading_pending(&self) -> bool {
        self.rd_pending
    }

    /// `reading_pending` after a range step since the function entry (an
    /// autorange step, a manual range), not the entry itself: FETCh? then
    /// answers +9.91E37 at once also before the function's first reading
    /// (main.rs).
    pub fn range_moving(&self) -> bool {
        self.rd_pending && self.row_t > self.entry
    }

    /// `r` was measured on the row the chip runs now (mode, AC+DC: either
    /// phase, and range): FETCh? never answers a reading from another
    /// range or function (device d2aff22: FETC? gave the 10 A value for
    /// 0.9 s after CONF:CURR:AC 0.06). The power meter and frequency (its
    /// readings carry the counter's range, not the row's): always.
    pub fn reading_current(&self, r: &Reading) -> bool {
        self.pw.on || self.mode == 14 || (dc_mode_of(r.mode) == dc_mode_of(self.mode) && r.range == self.range)
    }

    /// AC+DC / AUTO: a range or unit change from `old` (mode, range) of the
    /// same quantity (V or A; not the entry from another function, nor an
    /// AC <-> DC phase switch) starts the AC part's settle (ACS_STEP).
    pub(super) fn ac_settle_start(&mut self, now: u64, old: (u8, i8)) {
        let q = |m: u8| match m {
            0..=3 => 1,
            4..=9 => 2,
            _ => 0,
        };
        let (om, nm) = (dc_mode_of(old.0), dc_mode_of(self.mode));
        if self.acdc && !self.pw.on && q(om) != 0 && q(om) == q(nm) && (om, old.1) != (nm, self.range) {
            self.acs_begin(now, false);
            self.acs_dc = f32::NAN;
            // AC+DC: no reading until the AC part is back, also in the DC
            // phase in between (the AC part held from the old range belongs
            // to a signal that may have moved: an autorange step).
            if !self.cpl_auto {
                self.acdc_known |= self.acdc_seen;
                self.acdc_seen &= !1;
            }
        }
    }

    /// Start (or restart) the AC part's settle (ACS_STEP).
    pub(super) fn acs_begin(&mut self, now: u64, step: bool) {
        self.acs_step = step;
        self.acs_t0 = now.max(1);
        self.acs_prev = -1.0;
        self.acs_d = -1.0;
        self.acs_flat = 0;
    }

    /// AC+DC (method A) DC result `x` (vetted), before its autorange: a DC
    /// part that moved by more than ACS_DC_STEP of the range is an input
    /// step (the AC part's settle starts). True while such a settle runs:
    /// no step down then (the magnitude would use the stale AC part; device
    /// decaf60 / emulator: a DC -> AC current step walked uA -> 10 A -> mA).
    pub(super) fn acs_dc_step(&mut self, now: u64, x: f32, lim: f32) -> bool {
        if !self.acdc || self.am_on() {
            return false;
        }
        if self.acs_t0 == 0 && (x - self.acs_dc).abs() > ACS_DC_STEP * lim {
            self.acs_begin(now, true);
        }
        self.acs_t0 != 0 && self.acs_step
    }

    /// One AC result `ac` of method A's AC phase while the AC part settles
    /// after a range change or an input step (`acs_t0` != 0): true =
    /// discard it. On success the settle ends and this result is used.
    pub(super) fn ac_settle_step(&mut self, now: u64, ac: f32, lim: f32) -> bool {
        if self.acs_t0 == 0 {
            return false;
        }
        let prev = self.acs_prev;
        if now.saturating_sub(self.acs_t0) >= ACS_MAX_MS && prev >= 0.0 && ac > ACS_JUMP * prev + ACS_JUMP_FLOOR * lim {
            // The time limit ran out on a jump: an input step that came while
            // the settle ran (device c8c2f02: 4.0 -> 5.8 V ~4.6 s after a 60 ->
            // 6 V step; the limit took 0.84 / 2.4 V as the AC part, and 2.4 V
            // stepped 6 -> 60 V). Its own settle starts here.
            self.acs_begin(now, true);
            self.acs_prev = ac;
            self.acs_tp = now;
            return true;
        }
        let near = prev >= 0.0 && now.saturating_sub(self.acs_tp) <= ACS_NEAR_MS;
        let flat = acs_flat(prev, self.acs_d, ac, near);
        self.acs_d = if near { prev - ac } else { -1.0 };
        self.acs_flat = if flat { self.acs_flat.saturating_add(1) } else { 0 };
        self.acs_prev = ac;
        self.acs_tp = now;
        let done = now.saturating_sub(self.acs_t0) >= ACS_MAX_MS || self.acs_flat >= ACS_FLAT_N || ac < ACS_FLOOR * lim;
        if done {
            self.acs_t0 = 0;
        }
        !done
    }

    /// AC+DC DC phase: the settle's time limit ran out with no AC result
    /// since (the DC phase is ~1 s): the last AC result held is the AC part.
    pub(super) fn ac_settle_cap(&mut self, now: u64) {
        if self.acs_t0 != 0 && now.saturating_sub(self.acs_t0) >= ACS_MAX_MS && self.acs_prev >= 0.0 {
            self.acs_t0 = 0;
            self.ac_raw = self.acs_prev;
            self.f_ac = self.acs_prev;
            self.acdc_seen |= 1;
        }
    }

    pub(super) fn reset_values(&mut self) {
        self.acdc_seen = 0;
        self.acdc_known = 0;
        self.acs_t0 = 0;
        self.acs_dc = f32::NAN;
        self.auto_n = 0;
        self.auto_votes = 0;
        self.auto_t0 = 0;
        self.auto_ac = false;
        self.dc_val = 0.0;
        self.ac_raw = 0.0;
        self.f_ac = 0.0;
        self.f_lpf = 0.0;
        self.ac_seed = true;
        // (AC+DC: its own settle, `ac_settle_step`; set_sub sets `acdc` first.
        // AC A: its vet. `set` resets again once `mode` is the new one.)
        self.ac_lead = if self.acdc || self.mode > 2 { 0 } else { 2 };
        self.f_dc = 0.0;
        self.f_diode = 0.0;
        self.f_cap = 0.0;
        self.cap_c = 0.0;
        self.ohm_settled = false;
        self.beep_class = 4;
        self.beep_on = false;
        self.t_phase = 0;
        self.t_votes = 0;
        // No value before a counter result past the settle: NaN, drawn "--"
        // (the AC V / A secondary line, the power meter's F).
        self.freq.f_khz = f32::NAN;
        self.freq.duty = f32::NAN;
        self.freq.range = 0;
        self.freq.n = 0;
        // No source history from another function (AC+DC's secondary
        // counter, an earlier frequency session): the first two results
        // of each source decide afresh.
        self.freq.last = [0.0; 2];
        self.freq.restart_sources();
        self.freq.src_alt = false;
        self.ramp.first = true;
    }

    /// SCPI function code: the stock mode, or 16 = V AC+DC, 17 = A AC+DC,
    /// FUNC_V_AUTO / FUNC_A_AUTO = the AUTO coupling (the setting: it does
    /// not change when AUTO switches between DC and AC, `func_shown`).
    pub fn func(&self) -> u8 {
        if self.pw.on {
            return pw::FUNC;
        }
        match (self.cpl_auto, self.acdc, self.mode) {
            (true, _, 0..=3) => FUNC_V_AUTO,
            (true, _, _) => FUNC_A_AUTO,
            (_, true, 0..=3) => 16,
            (_, true, _) => 17,
            (_, false, m) => m,
        }
    }

    /// The function of what is shown: `func`, but in AUTO the plain DC or AC
    /// mode of the part shown (= `meter::func_of` of its readings; the
    /// limits slot, the Limits page).
    pub fn func_shown(&self) -> u8 {
        if self.cpl_auto && !self.pw.on { self.shown_mode() } else { self.func() }
    }

    /// The HY3131 mode to draw the function's glyphs / bargraph with: the
    /// configured one, in AUTO the DC or AC mode of the part shown (the
    /// alternation's phase does not matter).
    pub fn shown_mode(&self) -> u8 {
        if !self.cpl_auto {
            return self.mode;
        }
        let dm = dc_mode_of(self.mode);
        if self.auto_ac { ac_mode_of(dm) } else { dm }
    }

    /// V / A sub-mode (stock m+5): 0 DC, 1 AC, 2 AC+DC; opendm40 3 = AUTO.
    pub fn sub(&self) -> u8 {
        if self.cpl_auto {
            3
        } else if self.acdc {
            2
        } else {
            matches!(self.mode, 0 | 2 | 4..=6) as u8
        }
    }

    /// The sub-mode for the Bluetooth mode byte (2 bits, the stock app knows
    /// 0..2): AUTO reports the part it shows (0 DC / 1 AC).
    pub(super) fn bt_sub(&self) -> u8 {
        if self.cpl_auto { self.auto_ac as u8 } else { self.sub() }
    }

    /// Set the V / A sub-mode (FUN_08013262 / FUN_08013134 cycle step, range
    /// page DC / AC / AC+DC buttons, BT command 06): auto range, V keeps the
    /// range (mV: r1), A keeps range % 2, values cleared (FUN_0803aad6).
    /// AC+DC starts in the DC phase, as the stock. 3 = AUTO coupling: the
    /// AC+DC alternation, showing the part it picks (`auto_eval`).
    pub fn set_sub(&mut self, clk: &mut Clock, sub: u8) {
        self.ovl_clear(clk.now_ms());
        let m = self.mode;
        let (dc, r, t) = match m {
            0..=3 => (m | 1, if m >= 2 { 1 } else { self.range }, 450),
            4..=9 => (if m >= 7 { m } else { m + 3 }, self.range.max(0) % 2, 650),
            _ => return,
        };
        let ac = if dc <= 3 { dc - 1 } else { dc - 3 };
        // Plain DC / AC: a button / SCPI entry (ENTRY_MS); AC+DC / AUTO
        // start with their DC phase's own settle.
        let t = if sub < 2 { ENTRY_MS } else { t };
        self.manual = false;
        self.acdc = sub >= 2;
        self.cpl_auto = sub == 3;
        self.phase_n = 0;
        self.reset_values();
        self.am_enter();
        self.set(clk, if sub == 1 { ac } else { dc }, r, t);
        // A coupling change starts the function afresh (`entry_ms`: the
        // AUTO coupling's SCPI wait counts from it) even on the same mode.
        self.entry = clk.now_ms();
        self.note_sub();
    }

    /// Enter a stock mode directly (SCPI, BT command 06). Auto range.
    /// 16 / 17 = V / A AC+DC (see `func`).
    pub fn select(&mut self, clk: &mut Clock, mode: u8) {
        self.ovl_clear(clk.now_ms());
        if mode == pw::FUNC {
            if !self.pw.on {
                self.pw_enter(clk);
            }
            return;
        }
        if (32..32 + T_NAMES.len() as u8).contains(&mode) {
            // 32 + k: temperature with sensor k (SCPI CONF/MEAS:TEMP <type>).
            self.t_sensor = mode - 32;
            self.mode = 255;
            self.select(clk, 15);
            return;
        }
        if mode == FUNC_V_AUTO || mode == FUNC_A_AUTO {
            self.select(clk, if mode == FUNC_V_AUTO { 1 } else { 8 });
            self.set_sub(clk, 3);
            return;
        }
        if mode >= 16 {
            self.select(clk, if mode == 16 { 1 } else { 8 });
            self.set_sub(clk, 2);
            return;
        }
        self.acdc = false;
        self.cpl_auto = false;
        self.manual = false;
        let (r, settle) = match mode {
            10 => (6, OHM_ENTRY_MS),
            11 => (0, 200),
            12 => (0, 100),
            13 => (if self.cap_last >= 5 { self.cap_last } else { CAP_R_MIN }, 200),
            14 => (0, 1000),
            15 => (self.t_range0(), 500),
            _ => (0, ENTRY_MS),
        };
        self.set(clk, mode.min(15), r, settle);
        self.note_sub();
        self.cap_hops = 0;
        // No grey value or discharge estimate from an earlier visit.
        self.cap_grey = 0.0;
        self.cap_dis_c = 0.0;
        if mode == 13 && r >= 5 {
            // Back to the last value's ramp range: discharge first, as a
            // step up from 60 uF does.
            self.ramp.discharging = true;
            self.cap_set_range(clk, r);
        }
    }

    pub fn press(&mut self, clk: &mut Clock, b: Button) {
        self.ovl_clear(clk.now_ms());
        // Power meter: any function button leaves it; A to the DC A mode of
        // the power meter's current range (a load current may still flow:
        // not the mA shunt of the usual A entry).
        let from_pw = self.pw.on.then(|| pw::iu_ir(self.pw.ik));
        let same = self.button() == b && from_pw.is_none();
        let m = self.mode;
        if same && matches!(b, Button::Volt | Button::Amp) {
            // DC -> AC -> AC+DC -> AUTO -> DC (the stock: DC -> AC ->
            // AC+DC, skipping AC+DC for model 0; AUTO is opendm40).
            let next = (self.sub() + 1) % 4;
            self.set_sub(clk, next);
            return;
        }
        if !same {
            self.acdc = false;
            self.cpl_auto = false;
        }
        // From another function: the button's last sub-mode (`submem`;
        // the ohm button its test current, `ohm_var`).
        let mem = self.sub_mem;
        match b {
            Button::Volt => {
                self.manual = false;
                self.set(clk, 1, 0, ENTRY_MS);
                let c = submem::coupling(mem, false);
                if c != 0 {
                    self.set_sub(clk, c);
                }
            }
            Button::Amp => {
                self.manual = false;
                match from_pw {
                    // From the power meter: its range's DC A (a load current
                    // may still flow), whatever A used last.
                    Some((iu, ir)) => self.set(clk, 7 + iu, ir as i8, 650),
                    None => {
                        let r = self.range.max(0) % 2;
                        self.set(clk, 8, r, ENTRY_MS);
                        let c = submem::coupling(mem, true);
                        if c != 0 {
                            self.set_sub(clk, c);
                        }
                    }
                }
            }
            Button::Ohm => {
                // A second tap toggles the test current ("ON"); 600 Mohm has
                // its own source (its range page hides the buttons too).
                if !same {
                    self.manual = false;
                    self.set(clk, 10, 6, OHM_ENTRY_MS);
                } else if !is_ohm600(self.mode, self.range) {
                    self.set_ohm_var(clk, self.ohm_var ^ 1);
                }
            }
            Button::Cap => {
                if !same {
                    self.manual = false;
                    self.set(clk, 13, 0, 200);
                }
            }
            Button::ContDiode => {
                self.manual = false;
                let to = match (same, m) {
                    (true, 12) => 11,
                    (true, _) => 12,
                    _ => submem::cont_diode(mem),
                };
                self.set(clk, to, 0, if to == 11 { 200 } else { 100 });
            }
            Button::HzTemp => {
                self.manual = false;
                let to = match (same, m) {
                    (true, 14) => 15,
                    (true, _) => 14,
                    _ => submem::hz_temp(mem),
                };
                let r = if to == 15 { self.t_range0() } else { 0 };
                self.set(clk, to, r, if to == 14 { 1000 } else { 500 });
            }
            // Again in the power meter: the next coupling, as a second tap
            // on V / A steps DC / AC / AC+DC (the app shows the wiring dialog
            // first when it was never confirmed).
            Button::Power => {
                if self.pw.on {
                    let c = pw::next_coupling(self.pw.coup);
                    self.pw_set_coupling(clk, c);
                } else {
                    self.pw_enter(clk);
                }
            }
        }
        self.note_sub();
    }

    /// AUTO key (FUN_0803ddf4, app_decompile.c:59745-59777): back to auto
    /// range; only when the range was fixed (manual or REL, m+3 != 0): V in mV
    /// with AUTO (m+6 == 1) -> V r0, A with AUTO (m+7 == 1) -> mA r0.
    pub fn auto_key(&mut self, clk: &mut Clock) {
        self.ovl_clear(clk.now_ms());
        if self.pw.on {
            return self.pw_set_ranges(clk, Some(None), Some(None));
        }
        let was_manual = self.manual;
        self.manual = false;
        if !was_manual {
            return;
        }
        match self.mode {
            2 | 3 if self.v_auto == 1 => self.set(clk, self.mode - 2, 0, 350),
            // A manual 60 ohm with the "ON" variant: AUTO continues from
            // 600 ohm (`ohm_auto_floor`); with the default one from 60 ohm.
            10 if self.range < self.ohm_auto_floor() => self.set(clk, 10, 1, 150),
            // 600 Mohm is not in the autorange: AUTO from its top, 60 Mohm.
            10 if self.range > OHM_AUTO_TOP => self.set(clk, 10, OHM_AUTO_TOP, 150),
            // Stock: m+5 == 1 (AC) -> 5, else (DC, AC+DC) -> 8.
            4..=9 if self.a_auto == 1 => {
                if self.sub() == 1 {
                    self.set(clk, 5, 0, 650)
                } else {
                    self.set(clk, 8, 0, 350)
                }
            }
            _ => {}
        }
    }

    /// Freeze the current range (REL does this) or release it.
    #[inline(never)] // size
    pub fn hold_range(&mut self, manual: bool) {
        if self.pw.on {
            return; // the power meter's ranges: its own page / SCPI
        }
        self.manual = manual;
    }

    /// Manual range from the MF popup: V items 600 mV, 6, 60, 600, 1000 V
    /// (0..4), 5 = 60 mV (the DC / AC mV r0 row, OP1 x10; the stock tables
    /// have it, its UI offers no 60 mV item); A items 600 uA, 6000 uA,
    /// 60 mA, 600 mA, 6 A, 10 A; ohm 1..6 (DM40C labels, COUNTS_MODEL),
    /// ohm 0 = the 60 ohm range (the stock has no item for it). `None` = AUTO, `Some(255)` =
    /// AUTO+ (V/A only).
    pub fn set_range(&mut self, clk: &mut Clock, item: Option<u8>) {
        self.ovl_clear(clk.now_ms());
        match (self.button(), item) {
            (Button::Volt, None) => {
                self.manual = false;
                self.v_auto = 3;
            }
            (Button::Volt, Some(255)) => {
                self.manual = false;
                self.v_auto = 1;
                // AUTO+ never steps to mV: leave it at once for the V
                // autorange's 6 V (device check 2f56ff9: AUTO -> AUTO+ on
                // 60 mV stayed there until the function was entered again).
                // AC+DC: into its DC phase, as poll_ac's mV -> V step.
                if matches!(self.mode, 2 | 3) {
                    let m = if self.acdc { 1 } else { self.mode - 2 };
                    self.set(clk, m, 0, 350);
                }
            }
            (Button::Amp, None) => {
                self.manual = false;
                self.a_auto = 3;
            }
            (Button::Amp, Some(255)) => {
                self.manual = false;
                self.a_auto = 1;
            }
            (Button::Volt, Some(i)) if i <= 5 => {
                let ac = self.sub() == 1;
                self.manual = true;
                let (m, r) = match i {
                    0 => (if ac { 2 } else { 3 }, 1),
                    5 => (if ac { 2 } else { 3 }, 0),
                    _ => (if ac { 0 } else { 1 }, i as i8 - 1),
                };
                if !self.same_row(m, r) {
                    // The stock's range write (S+7 != m+1: 0xfa, switch-
                    // latency.md proposal 4); AC+DC keeps its DC phase's 450.
                    self.set(clk, m, r, if self.acdc { 450 } else { RANGE_MS });
                }
            }
            (Button::Amp, Some(i)) if i <= 5 => {
                let ac = self.sub() == 1;
                let unit = 2 - (i / 2); // 0 A, 1 mA, 2 uA
                let m = if ac { 4 } else { 7 } + unit;
                self.manual = true;
                if !self.same_row(m, (i % 2) as i8) {
                    self.set(clk, m, (i % 2) as i8, 650);
                }
            }
            (Button::Ohm, None) => {
                self.manual = false;
                if self.mode == 10 && self.range < self.ohm_auto_floor() {
                    self.set(clk, 10, 1, 150);
                } else if self.mode == 10 && self.range > OHM_AUTO_TOP {
                    self.set(clk, 10, OHM_AUTO_TOP, 150);
                }
            }
            (Button::Cap, None) => {
                self.manual = false;
                self.cap_disp = None;
            }
            (Button::Cap, Some(i)) if i <= 7 => {
                let i = (i as i8).max(CAP_R_MIN);
                self.manual = true;
                // A manual range measured on a lower row (`cap_disp`): the
                // new choice is the range shown (owner 2026-10-31: the MF
                // page kept "6000uF" highlighted after another choice).
                let sub = self.cap_disp.take().is_some();
                if self.mode == 13 && (self.range != i || sub) {
                    self.cap_set_range(clk, i);
                }
            }
            // 7: the experimental 600 Mohm (`OHM600`), 8: nS (`OHMNS`), only
            // by this choice.
            (Button::Ohm, Some(i)) if i <= OHMNS as u8 => {
                self.manual = true;
                if !self.same_row(10, i as i8) {
                    self.set(clk, 10, i as i8, 150);
                }
            }
            _ => {}
        }
    }

    /// `set_range`: the chip already runs mode `m` (AC+DC: either phase of
    /// it) on range `r`, so choosing that item again (the highlighted item
    /// tapped, SCPI `<f>:RANG` with the present range, sigrok `range=`, or
    /// AUTO -> manual on the range AUTO is on) only makes the range manual.
    /// Rewriting the row then restarted the conversion behind a 450 ms (then)
    /// settle that reset nothing (`set` with the mode unchanged): 1-2
    /// readings of 25-51 % of the input on DC V (device check 540e056).
    pub(super) fn same_row(&self, m: u8, r: i8) -> bool {
        let other = match m {
            1 | 3 => m - 1,
            7..=9 => m - 3,
            _ => m,
        };
        !self.pw.on && self.range == r && (self.mode == m || (self.acdc && self.mode == other))
    }

    /// BT mode byte (bt_meas_v2_6.h section 2, forward FUN_0803c842):
    /// bits 0-2 group, 3-5 range field, 6-7 sub-mode.
    pub fn mode_byte(&self) -> u8 {
        if self.pw.on {
            return pw::bt_mode_byte(self.pw.v_auto, self.pw.vr);
        }
        let m = self.mode;
        match m {
            0..=3 => {
                let sub = self.bt_sub();
                let r = if self.manual {
                    if m >= 2 { 0 } else { self.range as u8 + 1 }
                } else if self.v_auto == 1 {
                    6
                } else {
                    5
                };
                sub << 6 | r << 3
            }
            4..=9 => {
                let sub = self.bt_sub();
                let unit = (m - 4) % 3; // 0 A, 1 mA, 2 uA
                let r = if self.manual {
                    [4, 2, 0][unit as usize] + self.range as u8
                } else if self.a_auto == 1 {
                    7
                } else {
                    6
                };
                sub << 6 | r << 3 | 1
            }
            10 => {
                // BT has no 60 ohm or 600 Mohm range: report them as 600
                // ohm / 60 Mohm.
                let r = if self.manual { self.range.clamp(1, 6) as u8 - 1 } else { 6 };
                self.ohm_var << 6 | r << 3 | 2
            }
            11 => 0x44,
            12 => 0x04,
            13 => 0x03,
            14 => 0x05,
            _ => 0x45,
        }
    }

    /// BT command 06 (reverse, FUN_0803c6a8 + FUN_0803c3b4). Returns true if
    /// the function or sub-mode changed (the caller then clears HOLD/REL).
    pub fn apply_mode_byte(&mut self, clk: &mut Clock, b: u8) -> bool {
        // The power meter's own byte (the phone echoing what cmd 09
        // reported) keeps it; any other byte leaves it (`select`).
        if self.pw.on && b == self.mode_byte() {
            return false;
        }
        // AUTO coupling: the byte it reports (the part shown as DC / AC)
        // echoed back keeps AUTO; any other byte sets what it says.
        if self.cpl_auto && b == self.mode_byte() {
            return false;
        }
        // The ohm ranges BT has no code for (60 ohm, 600 Mohm: reported as
        // 600 ohm / 60 Mohm, `mode_byte`): that byte echoed back keeps them.
        if self.mode == 10 && self.manual && matches!(self.range, 0 | OHM600 | OHMNS) && b == self.mode_byte() {
            return false;
        }
        self.ovl_clear(clk.now_ms());
        let (g, r, s) = (b & 7, (b >> 3) & 7, b >> 6);
        let before = (self.button(), self.mode_byte() & 0xC0);
        match g {
            0 => {
                if self.button() != Button::Volt {
                    self.select(clk, 1);
                }
                self.bt_acdc(s);
                let ac = s == 1;
                if r <= 4 {
                    self.manual = true;
                    if r == 0 {
                        self.set(clk, if ac { 2 } else { 3 }, 1, 450);
                    } else {
                        self.set(clk, if ac { 0 } else { 1 }, r as i8 - 1, 450);
                    }
                } else {
                    self.manual = false;
                    if r == 5 {
                        self.v_auto = 3;
                    } else if r == 6 {
                        self.v_auto = 1;
                    }
                    let mv = self.mode >= 2;
                    let (m, rr) = if r == 6 && mv { (0, 0) } else { ((mv as u8) * 2, self.range) };
                    let m = m + (!ac) as u8;
                    if m != self.mode {
                        self.set(clk, m, rr, 450);
                    }
                }
            }
            1 => {
                if self.button() != Button::Amp {
                    self.select(clk, 8);
                }
                self.bt_acdc(s);
                let ac = s == 1;
                if r <= 5 {
                    self.manual = true;
                    let m = if ac { 6 } else { 9 } - r / 2;
                    self.set(clk, m, (r % 2) as i8, 650);
                } else {
                    self.manual = false;
                    if r == 6 {
                        self.a_auto = 3;
                    } else {
                        self.a_auto = 1;
                    }
                    let mut unit = (self.mode - 4) % 3;
                    let mut rr = self.range;
                    if r == 7 && unit == 2 {
                        unit = 1;
                        rr = 0;
                    }
                    let m = if ac { 4 } else { 7 } + unit;
                    if m != self.mode || rr != self.range {
                        self.set(clk, m, rr, 650);
                    }
                }
            }
            2 => {
                if self.mode != 10 {
                    self.select(clk, 10);
                }
                self.ohm_var = s & 1;
                if r == 6 {
                    self.manual = false;
                    // AUTO from 600 Mohm starts at the autorange's top.
                    let rr = self.range.min(OHM_AUTO_TOP);
                    self.set(clk, 10, rr, 300);
                } else {
                    self.manual = true;
                    self.set(clk, 10, (r as i8 + 1).min(6), 150);
                }
            }
            3 => self.select(clk, 13),
            4 => self.select(clk, if s == 1 { 11 } else { 12 }),
            5 => self.select(clk, if s == 1 { 15 } else { 14 }),
            _ => {}
        }
        self.note_sub();
        before != (self.button(), self.mode_byte() & 0xC0)
    }

    /// BT command 06 sub-mode 2 = AC+DC (page+9 = s; AC+DC uses the DC HY
    /// mode, which the caller then selects for s != 1).
    pub(super) fn bt_acdc(&mut self, s: u8) {
        if s != 2 {
            self.diag_on = false;
        }
        // The stock byte has no AUTO: a byte that is not AUTO's own echo
        // (apply_mode_byte) ends it.
        self.cpl_auto = false;
        if (s == 2) != self.acdc {
            self.acdc = s == 2;
            self.phase_n = 0;
            self.reset_values();
        }
    }

    /// Anti-drop: pulse the latching V/A relay again into its current state.
    pub fn reassert_relay(&mut self, clk: &mut Clock) {
        if self.suspended {
            return;
        }
        if let Some(pa) = self.pa_now {
            relay_pa(clk, pa);
        }
    }

    /// `precond_ms` (device experiment): the thermocouple row (relay PA 1,
    /// the rest shunt) for that long, blocking, before the DC A row.
    #[inline(never)] // .cold (link-native.x): opt-in experiment
    pub(super) fn precondition(&mut self, clk: &mut Clock) {
        hy::quiesce();
        if self.pa_now != Some(1) {
            relay_pa(clk, 1);
            self.pa_now = Some(1);
        }
        relay_pe(2);
        hy::configure(&CFG_F15[0]);
        clk.delay_ms(self.precond_ms.min(2000) as u32);
        self.a_blind = false;
    }

    /// DBG:SENTinel:REG?: R20..R37 read back (48 hex digits), then the
    /// relay PA state (0 V/A, 1 the ohm network, 255 unknown), the mode,
    /// the range and `a_blind`.
    #[inline(never)] // .cold (link-native.x): DBG reply
    #[cfg_attr(not(feature = "dbg-sent"), allow(dead_code))]
    pub fn reg_text(&self, buf: &mut [u8; 72]) -> usize {
        let mut b = [0u8; 24];
        hy::read(0x20, &mut b);
        const H: &[u8; 16] = b"0123456789ABCDEF";
        let mut n = 0;
        for x in b {
            buf[n] = H[(x >> 4) as usize];
            buf[n + 1] = H[(x & 15) as usize];
            n += 2;
        }
        for v in [self.pa_now.unwrap_or(255), self.mode, self.range as u8, self.a_blind as u8] {
            buf[n] = b',';
            n += 1;
            let mut d = [0u8; 3];
            let mut k = 0;
            let mut x = v;
            loop {
                d[k] = b'0' + x % 10;
                k += 1;
                x /= 10;
                if x == 0 {
                    break;
                }
            }
            while k > 0 {
                k -= 1;
                buf[n] = d[k];
                n += 1;
            }
        }
        n
    }

    /// (Re)start measuring in the current mode.
    pub fn start(&mut self, clk: &mut Clock) {
        if self.wake_at != 0 && !self.suspended {
            // The rail came up < RAIL_SETTLE_MS ago and the chip ignores
            // writes until its supply is up: a row written now is lost (a
            // logger session started by a host on the Scope / Gen page,
            // where the DMM rail is off, ran with no samples: fastlogtest
            // --ui-nav). Wait out the rest of the settle (<= 50 ms).
            let now = clk.now_ms();
            if now < self.wake_at {
                clk.delay_ms((self.wake_at - now) as u32);
            }
        }
        self.wake_at = 0;
        self.wd_t = clk.now_ms();
        if self.pw.on {
            return self.pw_restart(clk);
        }
        let (m, r) = (self.mode, self.range);
        self.mode = 255;
        // The chip was another's (Wave view, logger), asleep or lost: the
        // sentinel's history starts over (`write_config` `fresh`).
        self.sent_mode = 255;
        self.a_blind = true;
        // ... and the A rows' SENSE comparator reads 0x70 for seconds after
        // a restart too (device 469f354 E2: A, Scope page, back).
        self.ohm_exit_t = Some(clk.now_ms());
        self.set(clk, m, r, 450);
    }
}
