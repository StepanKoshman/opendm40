//! The settings that survive a restart (app.rs `App`): the record's words,
//! `restore`.

use super::*;

impl App {
    /// Settings -> backup SRAM words.
    pub(super) fn persist_words(&self) -> [u32; crate::persist::WORDS] {
        let g = &self.gen.s;
        // The MCX settings (the wave view's are not persisted).
        let sc = &self.scope.mcx_settings();
        let mut p = [0u32; crate::persist::WORDS];
        p[0] = self.dim_idx as u32
            | (self.off_idx as u32) << 4
            | (self.start_page as u32) << 8
            | (self.bt_on as u32) << 12
            | (crate::scpi::idn_emul() as u32 & 1) << 14
            | (self.dmm.sub_mem() as u32) << 16
            | (ui::dmm_value_accent() as u32) << 22;
        // (p[0] bit 13 was the old "both rails" flag, default 1: retired so
        // units upgraded from it start in the new Auto default.) Bit 14: SCPI
        // *IDN? emulation (SYST:IDN:EMUL 34401A; never used before, 0 = OFF).
        // Bits 16..21: each function button's last sub-mode (dmm::submem;
        // never used before, 0 = the stock's entries).
        p[1] = self.backlight as u32 | (self.volume as u32) << 8 | (self.roll as u32) << 16;
        // The DMM function as restore_func starts it: AUTO's own steps
        // between V and mV (modes 2 / 3 <-> 0 / 1) are no settings change
        // (setfile.rs: a save per change).
        let f = match self.dmm.func() {
            f @ (2 | 3) => f - 2,
            f => f,
        };
        p[2] = f as u32 | (self.dmm.v_auto() as u32) << 8 | (self.dmm.a_auto() as u32) << 16 | (self.dmm.ohm_var() as u32) << 24;
        p[3] = Wave::ALL.iter().position(|&w| w == g.wave).unwrap_or(0) as u32 | (g.duty as u32) << 8;
        p[4] = g.freq_hz;
        p[5] = g.amp_v.to_bits();
        // FR-28 generator offset: 0 = auto (None), else |offset| with the
        // sign bit set (so 0.0 V is not 0).
        p[crate::persist::W_GEN_OFFS] = g.offset_v.map_or(0, |o| (-o.abs()).to_bits() | 0x8000_0000);
        p[6] = sc.tb as u32 | (sc.range as u32) << 8 | (sc.ac as u32) << 16 | (sc.rising as u32) << 17;
        p[7] = (sc.trig_row as u32 & 0xFFFF) | (sc.pos as u32) << 16;
        p[8] = sc.probe.to_bits();
        for i in 0..4 {
            p[9] |= (self.meas_sel[i] as u32) << (8 * i);
        }
        // Bits 8..15: the 5th item (opendm40; older firmware reads min(4)).
        p[10] = self.meas_n as u32 | (self.meas_sel[4] as u32) << 8;
        // v3 words (0 = default everywhere): p[11] bit 0 rails "Both always",
        // bits 8..11 temperature sensor; p[12..15] per-sensor temperature
        // offsets (i16, 0.1 C, two per word); p[16]/p[17] user NTC R25 (ohm) /
        // Beta as f32 bits.
        p[11] = self.rails_both as u32 | (self.dmm.t_sensor() as u32) << 8;
        let o = self.dmm.t_offs_raw();
        for (i, v) in o.iter().enumerate() {
            p[12 + i / 2] |= (*v as u16 as u32) << (16 * (i % 2));
        }
        let (r25, b) = self.dmm.ntc_user();
        p[16] = r25.to_bits();
        p[17] = b.to_bits();
        // v4 words (0 = default everywhere): p[18] bit 0 AutoHold on, bit 1
        // limit fail beep OFF, bits 8..16 limits checked per slot
        // (meter::lim_slot); p[19] bits 0..8 lower limit set, bits 16..24
        // upper limit set; p[20 + 2 i] / p[21 + 2 i] lower / upper limit of
        // slot i (f32 bits, SI). p[38] persist::W_DMM_EXT, p[39]
        // persist::W_GEN_OFFS.
        // p[6] bits 18..27: scope trigger position + 1 (0 = centre, older
        // records); bits 28..29: the V/div zoom of range 0 (Settings::vzoom,
        // 0 in older records: 10 mV/div); p[11] bits 16..31: the ohm null in
        // mohm (below; once the removed scope drag hold-to-grab ms, written
        // 0 then, so older records read "off").
        let m = &self.meter;
        p[18] = m.ahold as u32 | (!m.lim_beep as u32) << 1;
        // v10: the power slot's values at persist::W_LIM_W (its bits as the
        // other slots': p[18] bit 17, p[19] bits 9 / 25).
        for (i, l) in m.lim.iter().enumerate() {
            let w = if i == crate::meter::LIM_POWER { crate::persist::W_LIM_W } else { 20 + 2 * i };
            p[18] |= (l.on as u32) << (8 + i);
            p[19] |= (l.lo.is_some() as u32) << i | (l.hi.is_some() as u32) << (16 + i);
            p[w] = l.lo.unwrap_or(0.0).to_bits();
            p[w + 1] = l.hi.unwrap_or(0.0).to_bits();
        }
        p[6] |= (sc.hpos as u32 + 1) << 18 | (sc.vzoom.min(2) as u32) << 28;
        // Scope page: colour, brightness, tap-step mode (p[1] bits 17..29),
        // drag mode, swipes, persistence, pressed feedback, grid intensity
        // (p[11] bits 1..6, 12..15); 0 = default everywhere.
        let (mut p1, mut p11) = (p[1], p[11]);
        self.sp_persist(&mut p1, &mut p11);
        p[1] = p1;
        p[11] = p11;
        // p[11] bits 16..31 (once the removed drag hold, ignored on load
        // by older firmware): the ohm null in mohm (0 = off).
        let (cells, sel) = self.dmm.null_cells();
        let mohm = |k: usize| ((cells[k] * 1000.0 + 0.5) as u32).min(0xFFFF);
        p[11] |= mohm(0) << 16;
        p[crate::persist::W_NULL] = mohm(1) | mohm(2) << 16;
        // (bits 8..14: the scope statistics' window, scope_stat.rs)
        p[crate::persist::W_NULL + 1] = crate::persist::NULL_TAG << 24 | sel as u32 | (crate::scope_stat::len() as u32) << 8 | (self.dmm.ocomp as u32) << 15;
        self.sp_persist_ext(&mut p[crate::persist::W_SCOPE_EXT..]);
        // FR-05 rate + smoothing, UF-21 "V autorange flag is trusted" bit.
        let w = self.pw_words();
        p[crate::persist::W_POWER..crate::persist::W_POWER + app_power::PW_WORDS].copy_from_slice(&w);
        let z = self.pw_zd_words();
        p[crate::persist::W_POWER_ZD..crate::persist::W_POWER_ZD + app_power::PW_ZD_WORDS].copy_from_slice(&z);
        p[crate::persist::W_DMM_EXT] = crate::meter::ext_word(self.dmm.rate(), self.meter.smoothing())
            | if self.dmm_view.bar_on { 0 } else { crate::meter::EXT_HISTORY_ROW }
            | if self.dmm.temp_f() { crate::meter::EXT_TEMP_F } else { 0 }
            | ((!self.dmm.alert_mask() & crate::sentinel::M_JACK) as u32) << crate::meter::EXT_ALERT_OFF_SHIFT
            | if self.dmm.burden_show { crate::meter::EXT_BURDEN } else { 0 }
            | if self.dmm_view.acc_on { 0 } else { crate::meter::EXT_ACC_OFF }
            | if self.dmm.ohm_neg { crate::meter::EXT_OHM_NEG } else { 0 }
            | (self.alarm_mode.min(2) as u32) << crate::meter::EXT_DANGER_SHIFT
            | if self.mode_remember { crate::meter::EXT_MODE_REMEMBER } else { 0 }
            | if self.cont_always { 0 } else { crate::meter::EXT_CONT_VOL }
            // The USB disk mode asked for (owner 2026-11-12: kept).
            | if usb_ro().1 { 0 } else { crate::meter::EXT_USB_RW }
            | ui::trend_code(self.chart_rate) << crate::meter::EXT_TREND_SHIFT
            | self.fixed_range_item().map_or(0, |i| i as u32 + 1) << crate::meter::EXT_RANGE_SHIFT;
        let (ri, rd) = crate::csvlog::next();
        p[crate::persist::W_REC] = ri as u32 | (rd as u32) << 4 | (swap01(crate::csvlog::change()) as u32) << 8;
        // p[64..67]: the generator's modulation (persist::W_GEN_MOD; the rest
        // of the old touch calibration's words zero).
        let w = crate::persist::W_GEN_MOD;
        p[w] = crate::persist::GEN_MOD_TAG << 24
            | gen::Mod::ALL.iter().position(|&m| m == g.modu).unwrap_or(0) as u32
            | (g.am_depth as u32) << 8;
        p[w + 1] = g.mod_hz.to_bits();
        p[w + 2] = g.fm_dev_hz.to_bits();
        // v12: the scope's zero calibration (scope.rs ZTRIM; 0 = none).
        for (i, t) in scope::zero_trim().iter().enumerate() {
            p[crate::persist::W_SCOPE_ZERO + i / 4] |= (*t as u8 as u32) << (8 * (i % 4));
        }
        // v13: the DMM temperature correction (a preference).
        p[crate::persist::W_TCOR..crate::persist::W_TCOR + 10].copy_from_slice(&self.dmm.tc_words());
        p
    }

    /// The range page item of a range the user fixed in V, A or ohm (the
    /// settings: Mode Remember restores it). None in autorange, under REL
    /// (its range hold ends with REL), in the AUTO coupling and the power
    /// meter.
    pub(super) fn fixed_range_item(&self) -> Option<u8> {
        if self.dmm.is_auto() || self.meter.rel_active() || self.dmm.cpl_auto() || self.dmm.pw.on {
            return None;
        }
        let b = self.dmm.button();
        if !matches!(b, Button::Volt | Button::Amp | Button::Ohm) {
            return None;
        }
        let code = ui::range_code(self.dmm.hy_mode(), self.dmm.range().max(0) as u8);
        ui::range_items(b).iter().any(|it| it.1 == Some(code)).then_some(code)
    }

    /// Backup SRAM words -> settings. `same_session`: after a normal
    /// opendm40 boot (persist::same_session) that kept the backup SRAM (a
    /// reset, not a power-off) the measurement continues: the DMM function
    /// (an unknown code reads as DC V), its ranges / AUTO flags, AutoHold,
    /// the limits, rate and smoothing, the scope's acquisition, trigger,
    /// math and measurements, the power meter and the Record page. Otherwise
    /// only the preferences are restored (display, sound, power, BT, alerts,
    /// units, sensor, each function button's last sub-mode and the ohm test
    /// current, scope look and touch, the scope's zero calibration, the
    /// generator's setup) and the rest keeps its defaults, as the stock
    /// after a power-on. Mode Remember ON (the stock's Other Settings
    /// switch; its record: function, coupling, autorange flags, ohm variant,
    /// chart rate) continues the multimeter after a power-off too: the
    /// function and coupling, the AUTO / AUTO+ choices, a fixed V / A / ohm
    /// range, rate and smoothing, the trend
    /// timebase, and the scope's acquisition, trigger, math and
    /// measurements (owner 2026-11-02). Not AutoHold, the limits, REL or
    /// HOLD (as the stock: they change what the readout shows, unnoticed
    /// after a power-on), nor the power meter's settings or the Record page.
    #[inline(never)] // .cold (link-native.x): start-up only (App::new)
    pub(super) fn restore(&mut self, rec: &crate::persist::Record, same_session: bool, clk: &mut Clock) {
        let p = &rec.words;
        self.mode_remember = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_MODE_REMEMBER != 0;
        let cont = same_session || self.mode_remember;
        self.dim_idx = (p[0] & 3) as usize;
        self.off_idx = (p[0] >> 4 & 3) as usize;
        self.start_page = (p[0] >> 8 & 3) as usize;
        self.bt_on = p[0] >> 12 & 1 != 0;
        crate::scpi::set_idn_emul((p[0] >> 14 & 1) as u8);
        self.backlight = (p[1] & 0xFF).clamp(10, 100) as u8;
        self.volume = (p[1] >> 8 & 0xFF).min(100) as u8;
        self.cont_always = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_CONT_VOL == 0;
        crate::hy3131::set_beeper(self.volume > 0 || self.cont_always); // before the first DMM row
        // The USB disk mode (Settings > Other): as it was left.
        #[cfg(feature = "vdisk")]
        crate::vwrite::set_read_only_boot(p[crate::persist::W_DMM_EXT] & crate::meter::EXT_USB_RW == 0);
        self.roll = p[1] >> 16 & 1 != 0;
        self.scope.roll = self.roll;
        self.rails_both = p[11] & 1 != 0;
        ui::set_dmm_value_accent(p[0] >> 22 & 1 != 0);
        self.sp_restore(p[1], p[11]);
        self.sp_restore_preferences(&p[crate::persist::W_SCOPE_EXT..]);
        if cont {
            self.sp_restore_ext(&p[crate::persist::W_SCOPE_EXT..]);
        }
        let mut o = [0i16; 7];
        for (i, v) in o.iter_mut().enumerate() {
            *v = (p[12 + i / 2] >> (16 * (i % 2))) as u16 as i16;
        }
        self.dmm.set_t_offs_raw(o);
        if p[16] != 0 {
            self.dmm.set_ntc_user(f32::from_bits(p[16]), f32::from_bits(p[17]));
        }
        // v4: AutoHold, limits (all zero in older records = off / unset).
        let m = &mut self.meter;
        m.lim_beep = p[18] & 2 == 0;
        if same_session {
            m.ahold = p[18] & 1 != 0;
            for (i, l) in m.lim.iter_mut().enumerate() {
                let f = |w: u32, set: bool| Some(f32::from_bits(w)).filter(|v| set && v.is_finite());
                let w = if i == crate::meter::LIM_POWER { crate::persist::W_LIM_W } else { 20 + 2 * i };
                l.on = p[18] >> (8 + i) & 1 != 0;
                l.lo = f(p[w], p[19] >> i & 1 != 0);
                l.hi = f(p[w + 1], p[19] >> (16 + i) & 1 != 0);
            }
        }
        // Sensor and autorange flags before the mode, so a restored mode
        // enters with them.
        self.dmm.set_t_sensor(clk, (p[11] >> 8 & 0xF) as u8);
        let wn = crate::persist::W_NULL;
        let tagged = p[wn + 1] >> 24 == crate::persist::NULL_TAG;
        let c = if tagged { p[wn] } else { 0 };
        for (k, v) in [p[11] >> 16, c & 0xFFFF, c >> 16].into_iter().enumerate() {
            self.dmm.set_null_cell(k, v as f32 * 1e-3);
        }
        self.dmm.null_pick(if tagged { (p[wn + 1] & 3) as u8 } else { (p[11] >> 16 != 0) as u8 });
        let sl = (p[wn + 1] >> 8 & 0x7F) as u8;
        if tagged && sl >= 2 {
            crate::scope_stat::set_len(sl);
        }
        self.dmm.ocomp = tagged && p[wn + 1] & 1 << 15 != 0 && crate::ovl::ok();
        // FR-05 rate / smoothing; UF-21: a V autorange stored before the
        // AUTO+ default (no "trusted" bit in W_DMM_EXT) restores as AUTO+.
        let ext = crate::meter::ext_settings(p[crate::persist::W_DMM_EXT]);
        if cont {
            self.dmm.set_rate(ext.rate);
            self.meter.set_smoothing(ext.smooth);
            self.chart_rate = ui::trend_of_code(p[crate::persist::W_DMM_EXT] >> crate::meter::EXT_TREND_SHIFT & 7);
            let v_auto = if ext.v_auto_valid { (p[2] >> 8) as u8 } else { 1 };
            self.dmm.set_auto_flags(v_auto, (p[2] >> 16) as u8, (p[2] >> 24) as u8);
        }
        self.dmm_view.bar_on = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_HISTORY_ROW == 0;
        self.dmm.set_temp_f(p[crate::persist::W_DMM_EXT] & crate::meter::EXT_TEMP_F != 0);
        // Before the first row is written (select below).
        // (Bit 15, the removed "Leads in A?" reminder's OFF, is ignored.)
        let off = (p[crate::persist::W_DMM_EXT] >> crate::meter::EXT_ALERT_OFF_SHIFT) as u8 & crate::sentinel::M_JACK;
        self.dmm.sent.set_mask(!off & crate::sentinel::M_ALL);
        self.dmm.burden_show = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_BURDEN != 0;
        self.dmm_view.acc_on = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_ACC_OFF == 0;
        self.dmm.ohm_neg = p[crate::persist::W_DMM_EXT] & crate::meter::EXT_OHM_NEG != 0;
        // An unknown value (3) reads as Loud.
        self.alarm_mode = (p[crate::persist::W_DMM_EXT] >> crate::meter::EXT_DANGER_SHIFT & 3) as u8 % 3;
        if same_session {
            self.pw_restore(&p[crate::persist::W_POWER..crate::persist::W_POWER + app_power::PW_WORDS]);
            self.pw_zd_restore(&p[crate::persist::W_POWER_ZD..crate::persist::W_POWER_ZD + app_power::PW_ZD_WORDS]);
            // v8: Record page interval / duration (0 = the defaults; csvlog
            // maps an unknown index to the default).
            crate::csvlog::set_next((p[crate::persist::W_REC] & 0xF) as u8, (p[crate::persist::W_REC] >> 4 & 0xF) as u8);
            crate::csvlog::set_change(swap01((p[crate::persist::W_REC] >> 8 & 3) as u8));
        }
        let mode = if cont { restore_func(rec.version, p[2] as u8) } else { 1 };
        // Entering the power meter starts in DC (as V / A); a restart in it
        // keeps its coupling, as V / A keep theirs in the function code.
        let coup = self.dmm.pw.coup;
        self.dmm.select(clk, mode);
        if self.dmm.pw.on {
            self.dmm.pw_set_coupling(clk, coup);
        }
        // The buttons' last sub-modes and the ohm test current, a
        // preference (Mode Remember or not); after `select`, which notes its
        // own function.
        self.dmm.set_sub_mem((p[0] >> 16 & 0x3F) as u8, (p[2] >> 24) as u8);
        // Mode Remember: the fixed range of that function (a reset without
        // it starts in autorange, as before).
        let item = (p[crate::persist::W_DMM_EXT] >> crate::meter::EXT_RANGE_SHIFT & 0xF) as u8;
        if self.mode_remember && item != 0 && !self.dmm.cpl_auto() && !self.dmm.pw.on {
            let b = self.dmm.button();
            if matches!(b, Button::Volt | Button::Amp | Button::Ohm) && ui::range_items(b).iter().any(|it| it.1 == Some(item - 1)) {
                self.dmm.set_range(clk, Some(item - 1));
            }
        }
        let mut g = self.gen.s;
        g.wave = Wave::ALL[(p[3] & 3) as usize];
        g.duty = ((p[3] >> 8) & 0xFFFF).min(10000) as u16;
        g.freq_hz = gen::clamp_freq(p[4]);
        let a = f32::from_bits(p[5]);
        g.amp_v = if a.is_finite() { a.clamp(gen::AMP_MIN, gen::AMP_MAX) } else { 3.0 };
        let o = p[crate::persist::W_GEN_OFFS];
        g.offset_v = if o == 0 { None } else { Some(f32::from_bits(o & 0x7FFF_FFFF)) };
        // p[64..67]: the modulation, with its tag (older records: zeros or
        // the gone touch calibration, modulation off).
        let w = crate::persist::W_GEN_MOD;
        if p[w] >> 24 == crate::persist::GEN_MOD_TAG {
            g.modu = gen::Mod::ALL[((p[w] & 3) as usize).min(2)];
            g.am_depth = (p[w] >> 8) as u8;
            g.mod_hz = f32::from_bits(p[w + 1]);
            g.fm_dev_hz = f32::from_bits(p[w + 2]);
        }
        self.gen.s = g.normalised();
        // v12: the scope's zero calibration, a preference (0 = none).
        let mut zt = [0i8; 10];
        for (i, t) in zt.iter_mut().enumerate() {
            *t = (p[crate::persist::W_SCOPE_ZERO + i / 4] >> (8 * (i % 4))) as u8 as i8;
        }
        scope::set_zero_trim(zt);
        // v13: the DMM temperature correction, a preference (0 = off).
        self.dmm.set_tc_words(&p[crate::persist::W_TCOR..crate::persist::W_TCOR + 10]);
        // The probe factor: a preference (the probe stays on the jack),
        // kept also without Mode Remember (owner 2026-11-03).
        let pr = f32::from_bits(p[8]);
        if scope::PROBES.contains(&pr) {
            let mut sc = self.scope.s;
            sc.probe = pr;
            self.scope.apply(sc, 0);
        }
        // The scope's acquisition, trigger, math and measurements: as the
        // multimeter, kept after a power-off with Mode Remember ON.
        if !cont {
            return;
        }
        let mut sc = self.scope.s;
        sc.tb = (p[6] & 0xFF) as usize;
        sc.range = (p[6] >> 8 & 0xFF) as usize;
        sc.ac = p[6] >> 16 & 1 != 0;
        sc.rising = p[6] >> 17 & 1 != 0;
        sc.trig_row = (p[7] & 0xFFFF) as u16 as i16 as i32;
        sc.pos = (p[7] >> 16) as u16 as i16 as i32;
        let pr = f32::from_bits(p[8]);
        sc.probe = if scope::PROBES.contains(&pr) { pr } else { 1.0 };
        let h = (p[6] >> 18 & 0x3FF) as i32;
        sc.hpos = if h == 0 { 200 } else { h - 1 };
        sc.vzoom = (p[6] >> 28 & 3) as u8; // apply: 0 unless range 0
        // The saved level row is at the saved scale: its volts from there.
        self.scope.levels_reset();
        self.scope.apply(sc, 0);
        let n = (p[10] as usize & 0xff).min(crate::scope_meas::MAX_SEL);
        // Only valid measurement ids (0..19, index into meas_res.v, with or
        // without the CH2 flag), no duplicates (review 7389e8a L1).
        let mut k = 0;
        for i in 0..n {
            let id = if i < 4 { (p[9] >> (8 * i)) as u8 } else { (p[10] >> 8) as u8 };
            if crate::scope_meas::valid(id) && !self.meas_sel[..k].contains(&id) {
                self.meas_sel[k] = id;
                k += 1;
            }
        }
        self.meas_n = k;
        self.cursors_from_selection();
    }

    /// Save the settings now and then (cheap: 64 words of backup SRAM; the
    /// SPI-disk copy follows from main.rs, setfile::poll).
    pub fn persist(&mut self, now: u64) {
        if now >= self.persist_next {
            self.persist_next = now + 2000;
            self.persist_now();
        }
    }

    /// The settings into the backup SRAM at once (before a power-off). Not
    /// inlined: the 256-byte word array is gone before power_off's disk
    /// writes run.
    #[inline(never)]
    pub(super) fn persist_now(&self) {
        let w = self.persist_words();
        crate::persist::save(&w);
    }
}
