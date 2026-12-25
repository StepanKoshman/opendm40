//! The scope page: AUTO, the zero calibration and the kept settings (methods
//! of `App`, scope_page.rs).

use super::*;

impl App {
    // ------------------------------------------------------------ AUTO-set

    /// AUTO-set (stock mode 4, scope_gen_ui_v2_6.h sec. 4), phase 1: 5 us/div,
    /// position 0, V/div 10 V, 1 V, 100 mV, 10 mV until a record with a swing
    /// (30 % / 70 % levels more than 19 codes apart) is seen; each candidate
    /// waits 200 ms (relays, offset PWM) before its record counts. UF-04: the
    /// user's coupling is kept (the stock forces DC); only when an AC search
    /// finds nothing, it is repeated in DC.
    ///
    /// opendm40 fixes (device 2026-10-14, 100 Hz 0..9.6 V square ended at 5 us/div,
    /// 2 V/div, flat top): a 5 us/div record of a slow signal holds one edge
    /// or none, so phase 1 found a swing without a period (n < 2 crossings)
    /// and phase 2 took the timebase from Cycl of a one-edge / flat record
    /// (the noise-floor ~9 us); or a flat record clipped at a finer range let
    /// the descent go on until noise passed at 10 mV/div.
    ///  * Phase 1: a record flat at the ADC rail (clipped, no swing) means the
    ///    signal is beyond this range: the previous (coarser) candidate is
    ///    taken without descending further.
    ///  * Phase 3 (new): range known but no period: the period is measured at
    ///    AS_PERIOD_TB (500 us/div, then 20 ms/div); none at all (DC, < 5 Hz):
    ///    20 ms/div is kept.
    ///  * Phase 2: a clipped record moves to a coarser range and measures
    ///    again (at most AS_P2_MAX records); the timebase comes from the
    ///    30 / 70 % crossing period (>= 2 crossings), Cycl only when it agrees
    ///    with it within 2x; V/div = the finest that holds the swing in 6.4 div
    ///    with the centre at most 4 div off 0 V (the stock demands the whole
    ///    signal within +-4 div before centring, 5 V/div for 0..9.6 V); a range
    ///    that clipped in phase 2 is never the result. A result finer than the
    ///    measuring range is measured once more at that range (the centre
    ///    from a 10 V/div record is off by up to ~1 V).
    /// Each record's decision is logged (DBG:GEST? after "|AUTO", `autoset_log`).
    pub(crate) fn autoset_start(&mut self, now: u64) {
        if self.scope.wave_on() {
            self.sp_end_hold(now);
            self.wave_autoset(now);
            return;
        }
        self.sp_end_hold(now);
        let saved = self.scope.s;
        let mut st = saved;
        st.tb = 8;
        st.range = AS_CAND[0];
        st.vzoom = 0;
        st.pos = 0;
        st.mode = scope::TrigMode::Auto;
        st.run = true;
        as_log_clear();
        self.sp.autoset = Some(Autoset { phase: 1, idx: 0, round: 0, saved, settle: now + 200, abort: now + 15_000, refined: false, min_r: 0 });
        self.scope.apply(st, now);
    }

    /// Settings > Save > Zero cal (opendm40, owner 2026-11-14): the offset is
    /// the same in AC and DC (owner), so it is behind the coupling capacitor
    /// and is measured in AC: the probe's DC does not reach the front end,
    /// nothing to short or unplug. Each hardware range in turn at position
    /// 0, 2 ms/div (20 ms: whole 50 Hz periods of hum average out), AC,
    /// Auto; after 800 ms (the relays, the offset PWM's filter, the coupling
    /// capacitor) the second record's mean code sets the range's trim
    /// (scope::zero_add), used in AC and DC. A clipped record (a large AC
    /// signal) or one far off zero stops it, the ranges done so far kept.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.a2.sp_zero_start")] // region A2: C and B are full
    pub(crate) fn sp_zero_start(&mut self, now: u64) {
        if self.scope.wave_on() {
            return;
        }
        self.sp_end_hold(now);
        // SAFETY: main loop only.
        unsafe { ZC = Some(ZeroCal { r: 0, k: 0, t: 0, end: now + 30_000, saved: self.scope.s }) };
        self.toast(now, "Zero cal...", true);
        self.sp_zero_range(now);
    }

    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.a2.sp_zero_range")] // region A2: C and B are full
    pub(super) fn sp_zero_range(&mut self, now: u64) {
        // SAFETY: main loop only.
        let Some(z) = (unsafe { (*core::ptr::addr_of_mut!(ZC)).as_mut() }) else { return };
        let mut st = z.saved;
        st.range = z.r as usize;
        st.vzoom = 0;
        st.pos = 0;
        st.ac = true;
        st.tb = 16;
        st.mode = scope::TrigMode::Auto;
        st.run = true;
        st.ttype = 0;
        st.tsrc = scope::TSRC_CH1;
        z.t = now + 800;
        z.k = 0;
        self.scope_set(st, now);
    }

    /// One record during the zero calibration (App::scope_poll).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.a2.sp_zero_step")] // region A2: C and B are full
    pub(crate) fn sp_zero_step(&mut self, f: &scope::Frame, now: u64) {
        // SAFETY: main loop only.
        let Some(z) = (unsafe { (*core::ptr::addr_of_mut!(ZC)).as_mut() }) else { return };
        let n = f.data.len();
        if now < z.t || n < 16 {
            if now > z.end {
                self.sp_zero_end(now, "Zero cal: no records", false);
            }
            return;
        }
        z.k += 1;
        if z.k < 2 {
            return;
        }
        let (lo, hi) = f.data.min_max(0, n);
        let sum: u64 = (0..n).map(|i| f.data.at(i) as u64).sum();
        let ok = lo > 0 && hi < 1023 && self.scope.zero_add(sum as f32 / n as f32).is_some();
        if !ok {
            self.sp_zero_end(now, "Zero cal: signal too large", false);
            return;
        }
        z.r += 1;
        if z.r >= 10 {
            self.sp_zero_end(now, "Zero calibrated", true);
        } else {
            self.sp_zero_range(now);
        }
    }

    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.a2.sp_zero_end")] // region A2: C and B are full
    pub(super) fn sp_zero_end(&mut self, now: u64, msg: &str, ok: bool) {
        // SAFETY: main loop only.
        let Some(z) = (unsafe { (*core::ptr::addr_of_mut!(ZC)).take() }) else { return };
        self.scope_set(z.saved, now);
        self.toast(now, msg, ok);
    }

    /// One record during AUTO-set.
    #[inline(never)] // size
    pub(crate) fn autoset_step(&mut self, f: &scope::Frame, now: u64) {
        let Some(mut a) = self.sp.autoset else { return };
        if now < a.settle || f.data.len() < 16 {
            return;
        }
        let mut st = self.scope.s;
        let (lo, hi) = f.data.min_max(0, f.data.len());
        let pp = (hi - lo) as f32;
        let (l30, l70) = (lo as f32 + 0.3 * pp, lo as f32 + 0.7 * pp);
        let swing = l70 - l30 > 19.0;
        let clipped = lo == 0 || hi > 1022;
        // Period from rising crossings of the 30 % / 70 % levels.
        let (mut armed, mut first, mut last, mut n) = (false, 0usize, 0usize, 0u32);
        if swing {
            for i in 0..f.data.len() {
                let v = f.data.at(i) as f32;
                if v < l30 {
                    armed = true;
                } else if armed && v > l70 {
                    armed = false;
                    if n == 0 {
                        first = i;
                    }
                    last = i;
                    n += 1;
                }
            }
        }
        let period = if n >= 2 { (last - first) as f32 / (n - 1) as f32 / f.fs as f32 } else { 0.0 };
        as_log(a.phase, st.tb, st.range, lo, hi, n, period);
        // Trigger level for the next record at the middle of this one's swing
        // (its Auto timeout is 2 s at 20 ms/div: an untriggered record there
        // costs that much), else the centre row.
        let vmid = self.scope.volts((lo as f32 + hi as f32) / 2.0);
        let mid_row = |st: &scope::Settings| {
            let r = 140.0 + st.pos as f32 - 141.0 * vmid / (4.0 * scope::VDIV[st.range] * st.probe);
            if swing && r.is_finite() { (r as i32).clamp(10, 270) } else { 140 }
        };
        // Next step: apply `st` and wait for its record.
        let next = |me: &mut Self, a: Autoset, st: scope::Settings| {
            let mut a = a;
            a.settle = now + 200;
            me.sp.autoset = Some(a);
            me.scope.apply(st, now);
        };
        if a.phase == 1 {
            let beyond = clipped && !swing;
            if swing || beyond {
                if beyond {
                    // Flat at the rail: the signal is beyond this range.
                    st.range = if a.idx > 0 { AS_CAND[a.idx - 1] } else { 9 };
                } else if clipped {
                    st.range = (st.range + 3).min(9);
                }
                st.trig_row = mid_row(&st);
                a.idx = 0;
                if period > 0.0 {
                    st.tb = tb_for(period);
                    a.phase = 2;
                } else {
                    a.phase = 3;
                    st.tb = AS_PERIOD_TB[0];
                }
            } else if a.idx + 1 < AS_CAND.len() {
                a.idx += 1;
                st.range = AS_CAND[a.idx];
            } else if a.round == 0 || a.round == 2 {
                // Nothing at 5 us/div: the same search at 20 ms/div.
                a.round += 1;
                a.idx = 0;
                st.tb = 19;
                st.range = AS_CAND[0];
            } else if a.round == 1 && st.ac {
                // Nothing in AC: the same search in DC (UF-04).
                a.round = 2;
                a.idx = 0;
                st.ac = false;
                st.tb = 8;
                st.range = AS_CAND[0];
            } else {
                self.sp.autoset = None;
                self.scope_set(a.saved, now);
                self.toast(now, "AUTO: no signal found", false);
                return;
            }
            next(self, a, st);
            return;
        }
        if a.phase == 3 {
            // Range known, period not: coarser timebases until >= 2 cycles.
            if clipped && st.range < 9 {
                st.range = (st.range + 3).min(9);
            }
            st.trig_row = mid_row(&st);
            if period > 0.0 {
                st.tb = tb_for(period);
                a.phase = 2;
                a.idx = 0;
            } else if a.idx + 1 < AS_PERIOD_TB.len() {
                a.idx += 1;
                st.tb = AS_PERIOD_TB[a.idx];
            } else {
                // No period at all (DC or very slow): keep 20 ms/div.
                a.phase = 2;
                a.idx = 0;
            }
            next(self, a, st);
            return;
        }
        // Phase 2: a clipped record cannot be measured: coarser range, again.
        if clipped && st.range < 9 && (a.idx as u8) < AS_P2_MAX {
            a.idx += 1;
            a.min_r = a.min_r.max(st.range as u8 + 1);
            st.range = (st.range + 3).min(9);
            st.trig_row = mid_row(&st);
            next(self, a, st);
            return;
        }
        // V/div so that the swing fits 6.4 div, centred; trigger at the
        // middle; timebase from the measured cycle.
        let (vmax, vmin) = (self.scope.volts(hi as f32), self.scope.volts(lo as f32));
        let probe = st.probe;
        let mid = (vmax + vmin) / 2.0;
        let mut r = 9;
        for (i, &d) in scope::VDIV.iter().enumerate().skip(a.min_r as usize) {
            let d = d * probe;
            // The centre at most 4 div off 0 V (the stock's +-4 div window,
            // but for the centre only, so a 0..9.6 V signal gets 2 V/div).
            if (vmax - vmin) <= 6.4 * d && mid.abs() <= 4.0 * d {
                r = i;
                break;
            }
        }
        let coarser = r < st.range;
        st.range = r;
        st.pos = ((141.0 * mid / (4.0 * scope::VDIV[r] * probe)) as i32).clamp(-392, 392);
        st.trig_row = 140;
        let res = crate::scope_meas::compute(&f.data, f.fs as f32, &self.scope, false);
        let cyc = res.v[9];
        if period > 0.0 {
            let ok = cyc.is_finite() && cyc > 0.0 && cyc < 2.0 * period && cyc > 0.5 * period;
            st.tb = tb_for(if ok { cyc } else { period });
        }
        // Measured at a coarser range than the result (10 V/div: ~11 codes
        // per volt): the centre and the swing are off by up to ~1 V (device:
        // 0..9.6 V centred 0.5 div high, trigger at 3.7 V). Measure once
        // more at the result range, centred by this estimate.
        if coarser && !a.refined && (a.idx as u8) < AS_P2_MAX {
            a.refined = true;
            a.idx += 1;
            as_log(5, st.tb, st.range, lo, hi, n, period);
            next(self, a, st);
            return;
        }
        as_log(4, st.tb, st.range, lo, hi, n, if cyc.is_finite() { cyc } else { -1.0 });
        st.mode = scope::TrigMode::Auto;
        self.sp.autoset = None;
        self.scope_set(st, now);
        self.redraw = true;
        if a.saved.ac && !st.ac {
            self.toast(now, crate::dialog::AUTO_DC, true);
        }
    }

    // ------------------------------------------------------------ persist

    /// Page settings -> persist words (p[1] bits 17..29, p[11] bits 3..6,
    /// 12..15; p[11] bits 1..2, the removed "Scope drag" mode, stay 0 and
    /// are ignored on load).
    /// 12..15). p[1] bits 28..29: tap-step mode XOR TAP_DEFAULT (older
    /// records: 0 = the default).
    pub(crate) fn sp_persist(&self, p1: &mut u32, p11: &mut u32) {
        let s = &self.sp;
        *p1 |= ((s.colour as u32 ^ 2) & 0xF) << 17 | ((100 - s.bright.min(100)) as u32 & 0x7F) << 21;
        *p1 |= su::tap_code(s.tap_mode) << 28;
        *p11 |= (s.swipes as u32) << 3 | (s.persist as u32 & 3) << 4 | (!s.press_fx as u32) << 6;
        *p11 |= ((s.grid.min(100) as u32 / 10) ^ 5) << 12;
    }

    /// Extension words (persist::W_SCOPE_EXT..): [0] math flags / indices,
    /// [1] math offsets, [2] FFT centre (f32 bits), [6] UI accent; 0 = defaults
    /// everywhere (fields stored XOR their default).
    pub(crate) fn sp_persist_ext(&self, p: &mut [u32]) {
        let m = &self.sp.math;
        let d = Math::DEFAULT;
        p[0] = m.on as u32
            | ((m.mode == 6) as u32) << 1
            | ((m.colour ^ d.colour) as u32 & 0xF) << 2
            | ((m.db ^ d.db) as u32 & 0xF) << 6
            | ((m.vdiv ^ d.vdiv) as u32 & 0x1F) << 10
            | (m.vrms as u32) << 15
            | ((m.win ^ d.win) as u32 & 7) << 16
            | ((m.hz ^ d.hz) as u32 & 3) << 19
            // Bit 21: Display > Hi-res.
            | (self.sp.hires as u32) << 21;
        p[1] = ((m.fft_off - d.fft_off) as i16 as u16 as u32) | ((m.abs_off - d.abs_off) as i16 as u16 as u32) << 16;
        p[2] = m.ctr.to_bits();
        // [3] trigger type / pulse condition / runt row - default; [4] the
        // pulse width (f32 bits, 0 = default 1 ms).
        // The MCX settings (the wave view's trigger is not persisted).
        let s = &self.scope.mcx_settings();
        let dr = scope::Settings::DEFAULT.runt_row;
        // Bits 4 / 5: the trigger source GEN, the GEN trace shown.
        p[3] = (s.ttype as u32 & 3)
            | (s.pcond as u32 & 3) << 2
            | (s.tsrc as u32 & 1) << 4
            | (self.scope.gen_trace as u32) << 5
            | (self.ch2.on as u32) << 6
            // Bit 7: source DMM (CH2; bit 4 then 0).
            | ((s.tsrc == scope::TSRC_CH2) as u32) << 7
            // Bits 8..12: the GEN V/div index + 1 (0: not set yet).
            | ((self.scope.gen_vdiv as u32 + 1) & 0x1F) << 8
            // Bit 13: CH1 hidden.
            | (self.sp.ch1_off as u32) << 13
            // Bit 14: CH1 type Cur.
            | (self.sp.ch1_cur as u32) << 14
            // Bit 15: Persist DPO / HOT (p[11] bits 4..5 then 0 / 1).
            | ((self.sp.persist >= 4) as u32) << 15
            | ((s.runt_row - dr) as i16 as u16 as u32) << 16;
        p[4] = if s.pwidth == scope::Settings::DEFAULT.pwidth { 0 } else { s.pwidth.to_bits() };
        // [5] bits 0..15: the CH2 (DMM) trace's position (i16 rows, 0 = centre).
        p[5] = self.ch2.pos as u16 as u32;
        // [5] bits 16..19: the CH2 colour (scope_ui::CH2_COLOUR, 0 = magenta).
        p[5] |= (su::ch2_colour_idx() as u32 & 0xF) << 16;
        // [5] bits 20..23: the GEN colour (PALETTE index XOR its default
        // cyan, so 0 = cyan in older records).
        p[5] |= ((su::gen_colour_idx() ^ su::GEN_COLOUR_DEFAULT) as u32 & 0xF) << 20;
        // [5] bits 24..26: Display > Decay as the 0.4.25 index (0.3 s .. INF,
        // XOR its default 1 s, so 0 = 1 s in older records); 7 = 0.1 s, 6 =
        // 0.2 s (the entries added since, 0.4.26 / 0.4.27), so older records
        // keep their value.
        p[5] |= (match self.sp.decay {
            0 => 7,
            1 => 6,
            d => (d - 2) ^ 1,
        } as u32
            & 7)
            << 24;
        // [5] bit 27: Trigger > Counter.
        p[5] |= (self.scope.fcnt.want as u32) << 27;
        // [5] bit 28: the CUR tab is hidden (0 = shown, including older records).
        p[5] |= (self.sp.cur_hide as u32) << 28;
        // [6]: Settings > Display > Accent index; [7]: encoding marker for
        // migration from the previous XOR-blue-default encoding.
        p[6] = ui::accent_index() as u32;
        p[7] = 0xA7CC_0001;
    }

    /// Preferences kept through a power-off regardless of Mode Remember:
    /// the CH2 / GEN / math colours, UI accent, and whether the CUR tab is hidden.
    pub(crate) fn sp_restore_preferences(&mut self, p: &[u32]) {
        self.sp.cur_hide = p[5] >> 28 & 1 != 0;
        let accent = if p[7] == 0xA7CC_0001 {
            (p[6] & 0xF) as u8
        } else {
            // Before the marker, p[6] stored index XOR 4 (Blue). Translate
            // that palette order to the new Blue-first order.
            match ((p[6] & 0xF) as u8) ^ 4 {
                0 => 1,
                1 => 2,
                2 => 3,
                3 => 4,
                4 => 0,
                i => i,
            }
        };
        ui::set_accent_index(accent.min(ui::ACCENT_NAMES.len() as u8 - 1));
        self.sp.math.colour = ((p[0] >> 2 & 0xF) as u8 ^ Math::DEFAULT.colour).min(su::NPAL as u8 - 1);
        su::set_ch2_colour(((p[5] >> 16 & 0xF) as u8).min(su::NPAL as u8));
        su::set_gen_colour(((p[5] >> 20 & 0xF) as u8 ^ su::GEN_COLOUR_DEFAULT).min(su::NPAL as u8 - 1));
    }

    pub(crate) fn sp_restore_ext(&mut self, p: &[u32]) {
        let d = Math::DEFAULT;
        let w = p[0];
        let ctr = f32::from_bits(p[2]);
        self.sp.math = Math {
            on: w & 1 != 0,
            mode: if w >> 1 & 1 != 0 { 6 } else { 5 },
            colour: ((w >> 2 & 0xF) as u8 ^ d.colour).min(su::NPAL as u8 - 1),
            db: ((w >> 6 & 0xF) as u8 ^ d.db).min(12),
            vdiv: ((w >> 10 & 0x1F) as u8 ^ d.vdiv).min(21),
            vrms: w >> 15 & 1 != 0,
            win: ((w >> 16 & 7) as u8 ^ d.win).min(5),
            hz: (w >> 19 & 3) as u8 ^ d.hz,
            fft_off: (d.fft_off + (p[1] as u16 as i16) as i32).clamp(-392, 392),
            abs_off: (d.abs_off + ((p[1] >> 16) as u16 as i16) as i32).clamp(-392, 392),
            ctr: if ctr.is_finite() && ctr >= 0.0 { ctr } else { 0.0 },
        };
        let mut st = self.scope.s;
        let dd = scope::Settings::DEFAULT;
        st.ttype = (p[3] & 3).min(2) as u8;
        st.pcond = (p[3] >> 2 & 3).min(2) as u8;
        st.tsrc = if p[3] >> 7 & 1 != 0 { scope::TSRC_CH2 } else { (p[3] >> 4 & 1) as u8 };
        self.scope.gen_trace = p[3] >> 5 & 1 != 0;
        self.scope.gen_vdiv = ((p[3] >> 8 & 0x1F) as u8).wrapping_sub(1);
        self.ch2.on = p[3] >> 6 & 1 != 0;
        self.sp.ch1_off = p[3] >> 13 & 1 != 0;
        self.sp.ch1_cur = p[3] >> 14 & 1 != 0;
        self.sp.hires = p[0] >> 21 & 1 != 0;
        self.sp.decay = match (p[5] >> 24 & 7) as u8 {
            7 => 0,
            6 => 1,
            s => ((s ^ 1) + 2).min(crate::scope_dpo::DECAY_MS.len() as u8 - 1),
        };
        if p[3] >> 15 & 1 != 0 && crate::scope_dpo::ENABLED {
            self.sp.persist = 4 + (self.sp.persist & 1);
        }
        self.scope.fcnt.want = p[5] >> 27 & 1 != 0;
        self.ch2.pos = (p[5] as u16 as i16).clamp(-392, 392);
        self.scope.ch2_pos = self.ch2.pos;
        self.scope.ch2_on = self.ch2.on;
        st.runt_row = dd.runt_row + (p[3] >> 16) as u16 as i16 as i32;
        st.pwidth = if p[4] == 0 { dd.pwidth } else { f32::from_bits(p[4]) };
        self.scope.apply(st, 0);
    }

    pub(crate) fn sp_restore(&mut self, p1: u32, p11: u32) {
        let s = &mut self.sp;
        s.colour = ((p1 >> 17 & 0xF) ^ 2).min(su::NPAL as u32 - 1) as u8;
        s.bright = 100 - (p1 >> 21 & 0x7F).min(100) as u8;
        s.swipes = p11 >> 3 & 1 != 0;
        s.persist = (p11 >> 4 & 3) as u8;
        s.press_fx = p11 >> 6 & 1 == 0;
        s.grid = (((p11 >> 12 & 0xF) ^ 5).min(10) * 10) as u8;
        s.tap_mode = su::tap_decode(p1 >> 28);
    }
}
