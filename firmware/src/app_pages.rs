//! Pages that are drawn as a whole and their taps (app.rs `App`): the static
//! parts, Settings, Device info, the temperature's source, `tap_page`.

use super::*;

impl App {
    /// What a page draw takes from the app state, before drawing.
    pub(super) fn draw_state(&mut self) {
        self.dmm_view.label = self.t_label();
        self.dmm_view.ohm_null = self.dmm.ohm_null() > 0.0;
        self.dmm_view.ohm_ocomp = self.dmm.ocomp;
        self.auto_drawn = if self.dmm.cpl_auto() { self.dmm.shown_mode() } else { 255 };
        ui::set_cpl_auto(self.dmm.cpl_auto());
        ui::set_sub_mem(self.dmm.sub_mem());
        // The power meter's AC+DC parts layout (doc 3.17): this page only.
        ui::set_pw_parts(self.view == View::Dmm && self.pw_parts_want());
        // The range pages' Record button: red while recording.
        ui::set_rec_on(crate::csvlog::active() || crate::fastlog::active());
    }

    pub(super) fn draw_static(&mut self) {
        self.draw_state();
        match self.view {
            View::Dmm => {
                self.dmm_view.power = self.dmm.pw.on;
                self.pw_btn_glyph();
                self.dmm_view.draw_static(self.dmm.button(), self.dmm.shown_mode(), self.dmm.sub() == 2 || self.dmm.pw.on, self.dmm.ohm_var() == 1);
                self.pw_rng_key = 0;
                if self.dmm.pw.on {
                    ui::pw::side_clear(&mut self.dmm_view.pwc);
                    // A drawn pending page is gone: draw it again.
                    if self.pw_pending == 2 {
                        self.pw_pending = 1;
                    }
                } else if !self.dmm_view.bar_on {
                    ui::history(&self.hist, self.hist_n, self.hist_new);
                }
                self.hv_shown = 0;
            }
            View::DmmScope => {
                // The stock scope page with the meter strip (scope_page.rs).
                self.dmm_view.invalidate();
                self.sp_draw_static();
                self.hv_shown = 0;
            }
            View::Scope => self.sp_draw_static(),
            View::Gen => ui::gen_static(&self.gen),
            View::GenMod => ui::gen_mod_page(&self.gen),
            View::Keypad => {
                if matches!(self.kp_target, 3 | 4) {
                    self.limits_page();
                } else if self.kp_dmm() {
                    self.with_temp_page(None);
                } else if self.kp_back() == View::GenMod {
                    ui::gen_mod_page(&self.gen);
                } else {
                    ui::gen_static(&self.gen);
                }
                let (title, unit) = self.kp_labels();
                let n = self.kp_n;
                let t = core::str::from_utf8(&self.kp_buf[..n]).unwrap_or("");
                ui::keypad(self.kp_kind(), title, t, unit, self.kp_sel);
            }
            View::Limits => self.limits_page(),
            View::Record => self.record_page(),
            View::Inrush => self.inrush_page(),
            View::Decode => self.log_page(),
            View::Menu => ui::main_menu(ui::view_name(self.combo)),
            View::Range if self.dmm.hy_mode() == 15 => {
                self.with_temp_page(None);
                self.temp_info_tick(true);
            }
            View::Range if self.dmm.pw.on => {
                ui::pw::settings_page(&self.dmm.pw_state());
                self.pw_status_key = ui::pw::settings_status(&self.dmm.pw, 0, self.pw_help);
            }
            View::Range => {
                let b = self.dmm.button();
                let sel = self.range_sel();
                // UF-21: AUTO+ (never steps down to mV) is the recommended V
                // autorange; warn while the mV-first AUTO is in use.
                let note = (b == Button::Volt).then(|| {
                    if self.dmm.mv_auto_warn() { (dmm::MV_AUTO_WARN, true) } else { ("AUTO+ recommended: never steps to mV", false) }
                });
                let sub = if b == Button::Ohm { self.dmm.ohm_sub() } else { self.dmm.sub() };
                ui::range_page(b, sel, sub, note);
                if app_wave::WAVE_BUILD && matches!(b, Button::Volt | Button::Amp) {
                    ui::wave_button();
                }
                if app_wave::WAVE_BUILD && b == Button::Amp {
                    ui::inrush_button();
                }
                if b == Button::Ohm {
                    ui::ohm_null_button(self.dmm.null_cells());
                }
            }
            View::Settings => self.settings_draw(),
            View::Gallery => crate::gallery::get().draw(),
            View::Device => self.device_draw(),
            // Only opened with a valid overlay (Device page tap below).
            View::Firmware => crate::fwlist::draw(),
            View::Tcor => crate::tcorpage::draw(&self.dmm, self.now),
        }
        self.draw_reading();
    }

    /// Settings (View::Settings): every value text, then the page. Region C:
    /// a page draw, no stream runs there.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn settings_draw(&mut self) {
        // Every setting's value text, by id (ui::S_*); the shown
        // section picks its rows.
        // FR-05: rate setting and the measured readings/s.
        let mut rb = [0u8; 16];
        let rps = ui::rps_text(&mut rb, self.dmm.reading_period_ms());
        let mut vb = [0u8; 32];
        let mut n = 0;
        let applies = self.dmm.rate_applies();
        for part in [dmm::RATE_NAMES[self.dmm.rate() as usize], if applies { "  " } else { " (n/a here)" }, if applies { rps } else { "" }] {
            let k = part.len().min(32 - n);
            vb[n..n + k].copy_from_slice(&part.as_bytes()[..k]);
            n += k;
        }
        let mut ab = [0u8; 16];
        self.usb_ro_drawn = usb_ro();
        let mut b = [[0u8; 8]; 2];
        let pct = |b: &mut [u8; 8], v: u8| -> usize {
            let mut t = [0u8; 16];
            let s = crate::dmm::format(&mut t, v as f32, 0);
            b[..s.len()].copy_from_slice(s.as_bytes());
            b[s.len()] = b'%';
            s.len() + 1
        };
        let [b0, b1] = &mut b;
        let n0 = pct(b0, self.backlight);
        let n1 = pct(b1, self.volume);
        let mut vals = [""; ui::SET_N];
        vals[ui::S_DIM as usize] = DIM_TXT[self.dim_idx];
        vals[ui::S_SHUTDOWN as usize] = OFF_TXT[self.off_idx];
        vals[ui::S_BACKLIGHT as usize] = core::str::from_utf8(&b0[..n0]).unwrap_or("");
        vals[ui::S_VOLUME as usize] = core::str::from_utf8(&b1[..n1]).unwrap_or("");
        vals[ui::S_BT as usize] = if self.bt_on { "ON" } else { "OFF" };
        vals[ui::S_START as usize] = ui::view_name(START[self.start_page]);
        vals[ui::S_RAILS as usize] = if self.rails_both { "Both always" } else { "Auto (per view)" };
        vals[ui::S_RATE as usize] = core::str::from_utf8(&vb[..n]).unwrap_or("");
        vals[ui::S_SMOOTH as usize] = crate::meter::SMOOTH_NAMES[self.meter.smoothing() as usize];
        vals[ui::S_DMM_ROW as usize] = if self.dmm_view.bar_on { "Bargraph" } else { "History" };
        vals[ui::S_TEMP_UNIT as usize] = if self.dmm.temp_f() { "\u{2109} (Fahrenheit)" } else { "\u{2103} (Celsius)" };
        vals[ui::S_SWIPE as usize] = if self.sp.swipes { "Top bar" } else { "Off (stock)" };
        vals[ui::S_PRESS as usize] = if self.sp.press_fx { "ON" } else { "OFF (stock)" };
        vals[ui::S_TAP_STEP as usize] = crate::scope_ui::TAP_NAMES[self.sp.tap_mode.min(2) as usize];
        vals[ui::S_JACK as usize] = alert_mask_name(&mut ab, self.dmm.alert_mask());
        vals[ui::S_ALARM as usize] = crate::danger::NAMES[self.alarm_mode.min(2) as usize];
        vals[ui::S_USB as usize] = ui::usb_disk_name(self.usb_ro_drawn.0, self.usb_ro_drawn.1);
        vals[ui::S_BURDEN as usize] = if self.dmm.burden_show { "ON (A, mA, uA)" } else { "OFF (stock)" };
        vals[ui::S_ACC as usize] = if self.dmm_view.acc_on { "ON" } else { "OFF" };
        vals[ui::S_ACCENT as usize] = ui::accent_name();
        vals[ui::S_DMM_VALUE_ACCENT as usize] = if ui::dmm_value_accent() { "Accent" } else { "Standard" };
        vals[ui::S_OHM_NEG as usize] = if self.dmm.ohm_neg { "ON" } else { "OFF (stock)" };
        vals[ui::S_TCOR as usize] = if self.dmm.tc_on { "ON" } else { "OFF" };
        vals[ui::S_REMEMBER as usize] = if self.mode_remember { "ON" } else { "OFF" };
        vals[ui::S_CONT as usize] = if self.cont_always { "Always" } else { "With volume" };
        ui::settings(self.set_tab, &vals);
    }

    /// Menu > Gallery: the gallery lives in the overlay (ovl.rs, region D):
    /// only with a valid one in sector 11 (a page tap: region C).
    #[inline(never)]
    pub(super) fn gallery_open(&mut self, clk: &mut Clock) {
        if crate::ovl::ok() {
            crate::gallery::get().open();
            self.show(View::Gallery, clk);
        } else {
            let now = clk.now_ms();
            self.toast(now, crate::cold_str!("Needs the full update file"), false);
        }
    }

    /// The inrush page from the MF page, or a long press on A (`long`): its
    /// code is in the overlay (a tap: region C).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn inrush_go(&mut self, clk: &mut Clock, long: bool) {
        if !crate::ovl::ok() {
            let now = clk.now_ms();
            self.toast(now, crate::cold_str!("Needs the full update file"), false);
        } else if long {
            self.inrush_long_a(clk);
        } else {
            let _ = self.inrush_open(clk);
        }
    }

    /// The gallery loaded SCOP`n` as REF: the scope view shows it.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap in the gallery
    pub(super) fn gallery_ref(&mut self, n: u16, clk: &mut Clock) {
        let now = clk.now_ms();
        if self.scope.gen_trace {
            self.gen_trace_set(false, now);
        }
        self.show(View::Scope, clk);
        self.scope_invalidate();
        let mut t = crate::scope_ui::Txt::new(crate::cold_str!("REF = SCOP"));
        let d = [b'0' + (n / 100 % 10) as u8, b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8];
        t.push(core::str::from_utf8(&d).unwrap_or(""));
        self.toast(now, t.as_str(), true);
    }

    /// A tap / long press on the temperature correction page (tcorpage.rs).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a page tap
    pub(super) fn tcor_tap(&mut self, clk: &mut Clock, x: u16, y: u16, long: bool) {
        let now = clk.now_ms();
        match crate::tcorpage::touch(&mut self.dmm, x, y, long, now) {
            crate::tcorpage::Out::Back => self.show(View::Settings, clk),
            crate::tcorpage::Out::Edit(i) => self.kp_open(KP_TCOR + i as u8, clk),
            crate::tcorpage::Out::None => {}
        }
        self.beep(now, if long { 200 } else { 30 });
    }

    /// A tap on the Device page, a tap / long press on its Versions page
    /// (pages only: region C).
    #[inline(never)]
    pub(super) fn device_tap(&mut self, clk: &mut Clock, y: u16, long: bool) {
        let now = clk.now_ms();
        if self.view == View::Device {
            // The Versions row: the kept firmware versions (fwlist.rs, in
            // the overlay: only with a valid one). Any other tap goes back
            // to Settings (its parent; MENU goes on to the main menu, key()).
            if crate::ovl::ok() && y >= ui::DEVICE_VERSIONS_Y {
                crate::fwlist::open();
                self.show(View::Firmware, clk);
            } else {
                self.show(View::Settings, clk);
            }
            return;
        }
        if ui::title_back_hit(y) && !long {
            self.show(View::Device, clk);
            return;
        }
        match crate::fwlist::touch(y, long) {
            crate::fwlist::Out::Installing => self.toast(now, "Installing firmware...", true),
            crate::fwlist::Out::Toast(e) => self.toast(now, e, false),
            crate::fwlist::Out::None => {}
        }
    }

    /// Settings > Device (stock Device/About page): region C, page only.
    #[inline(never)]
    pub(super) fn device_draw(&mut self) {
        // Stock Device/About page (gui_v2_6.h §6): Vendor / Web / Model
        // / version lines. Only the fields opendm40 can actually source are
        // shown; stock's "Bluetooth Name:%s" is omitted.
        let model_name = match self.dmm.model() {
            0 => "DM40A",
            1 => "DM40B",
            2 => "DM40C",
            _ => "DM40?",
        };
        // Serial number and bootloader / hardware versions from the stock
        // boot-data block in internal flash (the versions are the BT cmd-02
        // reply's source, bt.rs): +0x0C serial number, +0x10 bootloader
        // major (minor 0), +0x11/+0x12 hardware
        // major/minor, as the stock Device page shows them. The copy made at
        // start-up (bt::boot_ver): 0x080A4000 is in the slow flash
        // bank, and a fast-log session may stream meanwhile.
        let mut snb = [0u8; 8];
        let sn = fmt_sn(&mut snb, crate::bt::boot_sn());
        let bd = crate::bt::boot_ver();
        let mut blb = [0u8; 16];
        let bl = fmt_ver(&mut blb, bd[0], Some(0));
        let mut hwb = [0u8; 16];
        let hw = fmt_ver(&mut hwb, bd[1], Some(bd[2]));
        // opendm40 firmware version (NOT the stock "Software V2.6").
        let mut fwb = [0u8; 48];
        let fw = ui::device_software(&mut fwb);
        // Order and labels follow the stock §6 line order
        // (gui_v2_6.h:99: SN / Bootloader / Software / Hardware); "Software"
        // carries the opendm40 version instead of the stock "V2.6".
        // MCU die temperature (power.rs, typical constants).
        let mut tb = [0u8; 24];
        let mut tn = 0;
        if self.power.mcu_t.is_finite() {
            let mut t = [0u8; 16];
            let s = dmm::format(&mut t, self.power.mcu_t, 1);
            tb[..s.len()].copy_from_slice(s.as_bytes());
            tn = s.len();
            tb[tn..tn + 8].copy_from_slice(b" C (MCU)");
            tn += 8;
        }
        let mcu = if tn > 0 { core::str::from_utf8(&tb[..tn]).unwrap_or("--") } else { "--" };
        // A fault of this image (fault.rs) in the Vendor line's place.
        let mut fb = [b' '; 19];
        let first = match crate::fault::last() {
            Some((pc, by)) => {
                fb[..8].copy_from_slice(&crate::fault::hex(pc).0);
                fb[9] = b'<';
                fb[11..].copy_from_slice(&crate::fault::hex(by).0);
                (crate::cold_str!("Last fault"), core::str::from_utf8(&fb).unwrap_or(""))
            }
            None => ("Vendor", "Alientek"),
        };
        let lines = [
            first,
            ("Model", model_name),
            ("SN", sn),
            ("Bootloader", bl),
            ("Software", fw),
            ("Hardware", hw),
            ("Board temp", mcu),
            (crate::cold_str!("Versions"), ovl_text()),
        ];
        ui::device_page(&lines);
    }

    /// Repaint the shown DMM reading in the DMM page / the combined view's
    /// meter strip (only what changed is drawn).
    pub(super) fn draw_reading(&mut self) {
        let Some(r) = self.shown_reading() else { return };
        let (hold, lim) = (self.meter.hold_state(), self.meter.verdict());
        match self.view {
            View::Dmm => {
                // DBG:PROF? "d.read" (digits + aux rows + labels).
                crate::prof::enter(crate::prof::DREAD);
                self.dmm_view.alt = self.strip_alt;
                self.dmm_view.acc = self.acc_ctx();
                self.dmm_view.ext_slot = self.dmm.ext_possible();
                self.dmm_view.reading(&r, hold, lim);
                crate::prof::exit(crate::prof::DREAD);
            }
            View::DmmScope => {
                let _ = (hold, lim);
                self.sp_strip();
            }
            _ => {}
        }
    }

    /// Status block contents (all bars).
    pub(super) fn status(&self, now: u64) -> ui::Status {
        ui::Status {
            uptime_s: (now / 1000) as u32,
            bt: self.bt_on && self.power.bt_connected(),
            usb: self.usb_host,
            bars: self.power.shown_bars(self.strip_alt),
            charging: self.power.on_charger(),
            locked: self.locked,
            rec: self.meter.stats.rec,
            csv: crate::csvlog::active(),
            rec_dim: crate::scope_ui::rec_blink(now),
            page: View::CYCLE.iter().position(|&v| v == self.view).map_or(255, |i| i as u8),
        }
    }

    /// `tap` on the pages (keypad, range, limits, record, settings, the
    /// generator). Region C: a tap where no AD2 stream runs.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn tap_page(&mut self, clk: &mut Clock, x: u16, y: u16) {
        let now = clk.now_ms();
        match self.view {
            View::Keypad => {
                let freq = self.kp_target == 0;
                let back = self.kp_back();
                let key = ui::keypad_hit(self.kp_kind(), x, y);
                // Select-all prefill: the first digit / '.' / backspace
                // replaces the whole value; H/K/M keep it selected (a unit
                // change); the sign toggle edits it.
                match key {
                    Some(b'=') | None => {}
                    Some(c) => {
                        if self.kp_sel && !matches!(c, b'H' | b'K' | b'M' | b'-') {
                            self.kp_n = 0;
                        }
                        if c != b'H' && c != b'K' && c != b'M' {
                            self.kp_sel = false;
                        }
                        self.kp_edit = true;
                    }
                }
                match key {
                    Some(b'=') => {
                        if self.kp_edit {
                            self.kp_apply();
                        }
                        if core::mem::take(&mut self.ntc_reenter) {
                            self.dmm.set_t_sensor(clk, 6);
                            self.func_changed();
                            self.last_raw = None;
                        }
                        self.show(back, clk);
                    }
                    Some(b'<') => self.kp_n = self.kp_n.saturating_sub(1),
                    Some(c @ (b'H' | b'K' | b'M')) => self.kp_mult = c,
                    Some(b'-') => {
                        // Sign toggle at the front.
                        let n = self.kp_n;
                        if self.kp_buf[..n].first() == Some(&b'-') {
                            self.kp_buf.copy_within(1..n, 0);
                            self.kp_n -= 1;
                        } else if n < self.kp_buf.len() - 1 {
                            self.kp_buf.copy_within(0..n, 1);
                            self.kp_buf[0] = b'-';
                            self.kp_n += 1;
                        }
                    }
                    Some(c) => {
                        // Limits: up to 5 digits plus sign and point.
                        let digits = self.kp_buf[..self.kp_n].iter().filter(|d| d.is_ascii_digit()).count();
                        let ok = match self.kp_target {
                            0 => self.kp_n < 7,
                            1 | 2 | 5 | KP_NTC_BETA | KP_AM_D => self.kp_n < 5,
                            KP_MOD_F | KP_FM_DEV => self.kp_n < 8,
                            KP_T_OFFS => self.kp_n < 5,
                            KP_NTC_R25 => self.kp_n < 7,
                            _ => c == b'.' || digits < 5,
                        };
                        if ok && self.kp_n < self.kp_buf.len() - 1 && !(c == b'.' && self.kp_buf[..self.kp_n].contains(&b'.')) {
                            self.kp_buf[self.kp_n] = c;
                            self.kp_n += 1;
                        }
                    }
                    None => {
                        // Outside the keypad: cancel.
                        if !(x >= 224 && y >= if freq { 142 } else { 100 }) {
                            self.show(back, clk);
                        }
                        return;
                    }
                }
                let (_, unit) = self.kp_labels();
                let n = self.kp_n;
                let t = core::str::from_utf8(&self.kp_buf[..n]).unwrap_or("");
                ui::keypad_input(freq, t, unit, self.kp_sel);
            }
            View::Range if self.dmm.hy_mode() == 15 => {
                let k = self.dmm.t_sensor();
                match ui::temp_hit(k, x, y) {
                    Some(ui::TK_OK) => {
                        let v = self.back_view;
                        self.show(v, clk);
                        return;
                    }
                    Some(ui::TK_LIMITS) => {
                        self.show(View::Limits, clk);
                        return;
                    }
                    Some(ui::TK_RECORD) => {
                        self.record_open(clk);
                        return;
                    }
                    Some(i @ 0..=6) => {
                        if i != k {
                            self.dmm.set_t_sensor(clk, i);
                            self.func_changed();
                            self.last_raw = None;
                        }
                    }
                    Some(ui::TK_UNIT) => {
                        let f = !self.dmm.temp_f();
                        self.set_temp_f(f);
                    }
                    Some(i @ (ui::TK_MINUS | ui::TK_PLUS)) => {
                        let d = if i == ui::TK_MINUS { -0.1 } else { 0.1 };
                        self.set_t_offs(self.dmm.t_offs(k) + d);
                        return;
                    }
                    Some(ui::TK_OFFS) => {
                        self.kp_open(KP_T_OFFS, clk);
                        return;
                    }
                    Some(ui::TK_R25) => {
                        self.kp_open(KP_NTC_R25, clk);
                        return;
                    }
                    Some(ui::TK_BETA) => {
                        self.kp_open(KP_NTC_BETA, clk);
                        return;
                    }
                    Some(_) | None => return,
                }
                self.redraw = true;
            }
            View::Range => {
                let b = self.dmm.button();
                if app_wave::WAVE_BUILD && matches!(b, Button::Volt | Button::Amp) && ui::wave_hit(x, y) {
                    self.wave_open(clk);
                    return;
                }
                if app_wave::WAVE_BUILD && b == Button::Amp && ui::inrush_hit(x, y) {
                    self.inrush_go(clk, false);
                    return;
                }
                match ui::range_hit(b, self.range_sel(), x, y) {
                    Some(Ok(i)) => {
                        let item = ui::range_items(b)[i].1;
                        let was = self.dmm.is_auto();
                        self.dmm.set_range(clk, item);
                        self.auto_entered(was);
                        self.meter.rel_off();
                        self.redraw = true;
                    }
                    Some(Err(2)) => {
                        let v = self.back_view;
                        self.show(v, clk);
                    }
                    Some(Err(4)) => self.show(View::Limits, clk),
                    Some(Err(7)) => self.record_open(clk),
                    Some(Err(5)) if b == Button::Amp => self.fuse_dialog(now, 0),
                    Some(Err(8)) if b == Button::Ohm => {
                        self.ohm_null_tap(now, false);
                        self.redraw = true;
                    }
                    Some(Err(9)) if b == Button::Ohm && crate::ovl::ok() => {
                        self.dmm.set_ocomp(clk, !self.dmm.ocomp);
                        self.redraw = true;
                    }
                    Some(Err(k @ 0..=1)) if b == Button::Ohm => {
                        if k != self.dmm.ohm_var() {
                            self.dmm.set_ohm_var(clk, k);
                            self.func_changed();
                        }
                        self.redraw = true;
                    }
                    Some(Err(k @ (0 | 1 | 3 | 6))) => {
                        // DC / AC / AC+DC / AUTO buttons (Err 0 / 1 / 3 / 6)
                        // -> sub-mode 0 / 1 / 2 / 3.
                        let sub = match k {
                            3 => 2,
                            6 => 3,
                            k => k,
                        };
                        if sub != self.dmm.sub() {
                            self.dmm.set_sub(clk, sub);
                            self.func_changed();
                        }
                        self.redraw = true;
                    }
                    Some(Err(_)) | None => {}
                }
            }
            View::Gen => {
                let mut st = self.gen.s;
                if ui::gen_run_hit(x, y) {
                    // RUN/STOP label: output on / off, as the RUN key.
                    st.on = !st.on;
                } else if ui::gen_wave_hit(x, y) {
                    let k = Wave::ALL.iter().position(|&w| w == st.wave).unwrap_or(0);
                    st.wave = Wave::ALL[(k + 1) % 4];
                } else if ui::gen_mod_hit(x, y) {
                    self.show(View::GenMod, clk);
                    return;
                } else if let Some(b) = ui::gen_box_hit(x, y) {
                    // Frequency, Vpp, Offset, Duty (square only, any f).
                    match b {
                        0 => self.kp_open(0, clk),
                        1 => self.kp_open(1, clk),
                        2 => self.kp_open(5, clk),
                        _ if st.wave == Wave::Square => self.kp_open(2, clk),
                        _ => {}
                    }
                    return;
                } else {
                    return;
                }
                // Wave change: the set frequency is kept as is (a wave that
                // cannot play it runs at its limit, gen::Gen::freq_clamped),
                // so cycling back to Square restores it.
                self.gen_set(st);
            }
            View::Limits => {
                if ui::title_back_hit(y) {
                    let v = self.limits_back();
                    self.show(v, clk);
                    return;
                }
                let slot = crate::meter::lim_slot(self.dmm.func_shown());
                let live = self.meter.live().copied().filter(|r| !r.main.ol && crate::meter::func_of(r) == self.dmm.func_shown());
                let l = &mut self.meter.lim[slot];
                match ui::list_hit(y, ui::LIMIT_ROWS.len()) {
                    Some(0) => {
                        let on = !self.meter.ahold;
                        self.meter.set_ahold(on);
                    }
                    Some(1) => l.on = !l.on,
                    Some(k @ (2 | 3)) => {
                        self.kp_unit = self.lim_unit();
                        self.kp_open(if k == 2 { 3 } else { 4 }, clk);
                        return;
                    }
                    // Limit = the live (REL-applied) reading; also turns the
                    // check on.
                    Some(k @ (4 | 5)) => match live {
                        Some(r) => {
                            if k == 4 {
                                l.hi = Some(r.si);
                            } else {
                                l.lo = Some(r.si);
                            }
                            l.on = true;
                        }
                        None => return,
                    },
                    Some(6) => {
                        l.hi = None;
                        l.lo = None;
                    }
                    Some(7) => self.meter.lim_beep = !self.meter.lim_beep,
                    Some(8) => {
                        self.record_open(clk);
                        return;
                    }
                    _ => return,
                }
                self.meter.recheck();
                self.redraw = true;
            }
            View::Record => {
                if ui::title_back_hit(y) {
                    let v = self.rec_back;
                    self.show(v, clk);
                    return;
                }
                let now = clk.now_ms();
                match ui::list_hit(y, ui::RECORD_ROWS.len()) {
                    Some(k) if ui::REC_STEP_ROWS.contains(&k) => {
                        // A running recording keeps its settings.
                        if crate::csvlog::active() {
                            self.beep(now, 300);
                            self.toast(now, "Stop the recording first", false);
                            return;
                        }
                        if crate::fastlog::active() {
                            self.beep(now, 300);
                            self.toast(now, "Stop the recording first", false);
                            return;
                        }
                        let (_, mut di) = crate::csvlog::next();
                        let mut ii = self.rec_ival() as u8;
                        let d = ui::record_step(x) as i16;
                        let step = |v: u8, n: usize| (v as i16 + d).clamp(0, n as i16 - 1) as u8;
                        match k {
                            0 => ii = step(ii, ui::REC_INTERVALS.len()),
                            1 => crate::csvlog::set_change(step(crate::csvlog::change(), ui::REC_CHANGES.len())),
                            _ => di = step(di, ui::REC_DURATIONS.len()),
                        }
                        self.rec_fast = ii as usize == ui::REC_FAST;
                        let ii = if self.rec_fast { crate::csvlog::next().0 } else { ii };
                        crate::csvlog::set_next(ii, di);
                    }
                    Some(ui::REC_START_ROW) if self.rec_fast || crate::fastlog::active() => {
                        if self.record_fast_tap(now, clk) {
                            return;
                        }
                    }
                    Some(ui::REC_START_ROW) => {
                        let was = crate::csvlog::active();
                        self.rec_toggle(now);
                        // Start returns to the DMM page it came from.
                        if !was && crate::csvlog::active() {
                            let v = self.back_view;
                            self.show(v, clk);
                            return;
                        }
                    }
                    _ => return,
                }
                self.redraw = true;
            }
            View::Settings => {
                if ui::title_back_hit(y) {
                    // Tapping the title bar ("< Back") returns to the menu.
                    self.show(View::Menu, clk);
                    return;
                }
                let id = match ui::settings_hit(self.set_tab, x, y) {
                    Some(ui::SetHit::Tab(t)) => {
                        if t == self.set_tab {
                            return;
                        }
                        self.set_tab = t;
                        self.redraw = true;
                        return;
                    }
                    Some(ui::SetHit::Row(r)) => match ui::settings_id(self.set_tab, r) {
                        Some(id) => id,
                        None => return,
                    },
                    None => return,
                };
                match id {
                    ui::S_DIM => self.dim_idx = (self.dim_idx + 1) % 4,
                    ui::S_SHUTDOWN => self.off_idx = (self.off_idx + 1) % 4,
                    // -/+ steppers (ui-review #12): Backlight on the
                    // 10, 15 ... 95, 100 grid, volume 10 % steps, clamped.
                    ui::S_BACKLIGHT => {
                        self.backlight = ui::backlight_step(self.backlight, ui::settings_step(x));
                        backlight(self.backlight);
                    }
                    ui::S_VOLUME => {
                        let d = ui::settings_step(x) as i16 * 10;
                        self.volume = (self.volume as i16 + d).clamp(0, 100) as u8;
                    }
                    ui::S_BT => self.bt_on = !self.bt_on,
                    ui::S_START => self.start_page = (self.start_page + 1) % 4,
                    ui::S_RAILS => {
                        let b = !self.rails_both;
                        self.set_rails_both(b, clk);
                    }
                    ui::S_RATE => self.dmm.set_rate(next_rate(self.dmm.rate())),
                    ui::S_SMOOTH => {
                        let s = Smooth::from_u8((self.meter.smoothing() as u8 + 1) % 3).unwrap_or(Smooth::Off);
                        self.meter.set_smoothing(s);
                    }
                    ui::S_DMM_ROW => self.dmm_view.bar_on = !self.dmm_view.bar_on,
                    ui::S_TEMP_UNIT => {
                        let f = !self.dmm.temp_f();
                        self.set_temp_f(f);
                    }
                    ui::S_SWIPE => self.sp.swipes = !self.sp.swipes,
                    ui::S_PRESS => self.sp.press_fx = !self.sp.press_fx,
                    ui::S_TAP_STEP => {
                        // Scope tap step: Corners -> Halves (stock) -> Off.
                        use crate::scope_ui::{TAP_CORNERS, TAP_HALVES, TAP_OFF};
                        self.sp.tap_mode = match self.sp.tap_mode {
                            TAP_CORNERS => TAP_HALVES,
                            TAP_HALVES => TAP_OFF,
                            _ => TAP_CORNERS,
                        };
                    }
                    ui::S_JACK => {
                        // Jack alerts: ON (all) -> A-JACK only -> OFF -> ON.
                        use crate::sentinel::{M_AJACK, M_JACK};
                        let j = match self.dmm.alert_mask() & M_JACK {
                            M_JACK => M_AJACK,
                            M_AJACK => 0,
                            _ => M_JACK,
                        };
                        self.dmm.set_alert_mask(clk, j);
                    }
                    ui::S_CONT => self.cont_always = !self.cont_always,
                    ui::S_ALARM => {
                        // Danger alarm (doc 4.10): Loud -> Volume -> Off.
                        self.alarm_mode = (self.alarm_mode + 1) % 3;
                    }
                    ui::S_USB => {
                        // USB disk (decision 2026-10-22 #6): Files live <->
                        // PC can edit; in force at the next bus reset (the
                        // host reads the WP bit when it mounts). Kept over
                        // a restart (this fork, owner 2026-11-12).
                        let ro = !usb_ro().1;
                        #[cfg(feature = "vdisk")]
                        crate::vwrite::set_read_only(ro);
                        if ro != usb_ro().0 {
                            // The row's new value first: a toast holds the
                            // page's repaint until it ends.
                            self.draw_static();
                            self.toast(clk.now_ms(), "Re-plug USB to apply", true);
                        }
                    }
                    ui::S_BURDEN => {
                        // Burden voltage in the A functions (doc 3.15):
                        // from the next reading on.
                        self.dmm.burden_show = !self.dmm.burden_show;
                    }
                    ui::S_DEVICE => {
                        self.show(View::Device, clk);
                        return;
                    }
                    ui::S_ACC => {
                        // Accuracy label (doc dmm-accuracy.md): from the
                        // next reading on.
                        self.dmm_view.acc_on = !self.dmm_view.acc_on;
                    }
                    ui::S_ACCENT => {
                        ui::set_accent_index((ui::accent_index() + 1) % ui::ACCENT_NAMES.len() as u8);
                        // Every screen uses this colour, so redraw the whole
                        // current page after the setting row's press feedback.
                        self.pressed = None;
                        self.press_shown = None;
                        self.redraw = true;
                    }
                    ui::S_DMM_VALUE_ACCENT => ui::set_dmm_value_accent(!ui::dmm_value_accent()),
                    ui::S_OHM_NEG => {
                        // Negative ohm: from the next reading on.
                        self.dmm.ohm_neg = !self.dmm.ohm_neg;
                    }
                    ui::S_TCOR => {
                        // Its page (tcorpage.rs, the overlay); without one
                        // the row toggles it, from the next reading on (the
                        // sensor read starts at the next poll).
                        if crate::ovl::ok() {
                            self.show(View::Tcor, clk);
                            return;
                        }
                        self.dmm.tc_on = !self.dmm.tc_on;
                    }
                    ui::S_REMEMBER => {
                        // Mode Remember: applies at the next power-on.
                        self.mode_remember = !self.mode_remember;
                    }
                    _ => return,
                }
                // A tapped row (not a stepper: its keys are the pressed
                // item): only that row again, with its new value, as its
                // release (app_press.rs; drawn even when the press was too
                // short to show). Else the page.
                if id == ui::S_ACCENT {
                    self.redraw = true;
                } else {
                    match self.pressed {
                        Some((View::Settings, t)) if t.part == 0 && t.row & 0x80 == 0 && ui::settings_id(self.set_tab, t.row as usize) == Some(id) => {
                            self.press_shown = self.pressed;
                        }
                        _ => self.redraw = true,
                    }
                }
            }
            _ => {}
        }
    }

    /// The temperature page's state (sensor, offset, unit, NTC user
    /// parameters, info line), then draw the page (None) or one of its keys
    /// (Some((code, pressed))). One function, not a closure parameter: four
    /// monomorphized copies of ~330 B each before (region C audit #1).
    #[inline(never)] // .cold (link-native.x): temperature page draw / taps
    pub(crate) fn with_temp_page(&self, key: Option<(u8, bool)>) {
        let k = self.dmm.t_sensor();
        let mut b = [0u8; 64];
        let n = self.temp_info_text(&mut b);
        let (r25, beta) = self.dmm.ntc_user();
        let p = ui::TempPage {
            sensor: k,
            offs: self.dmm.t_offs(k),
            unit_f: self.dmm.temp_f(),
            r25,
            beta,
            info: core::str::from_utf8(&b[..n]).unwrap_or(""),
        };
        match key {
            None => ui::temp_page(&p),
            Some((c, pressed)) => ui::temp_key(&p, c, pressed),
        }
    }

    /// The temperature page's info line into `b` (its length): the sensor
    /// current of a resistive sensor, else the cold junction.
    #[inline(never)] // .cold (link-native.x): temperature page only
    pub(super) fn temp_info_text(&self, b: &mut [u8; 64]) -> usize {
        let mut n = 0;
        let mut put = |t: &[u8]| {
            let m = t.len().min(64 - n);
            b[n..n + m].copy_from_slice(&t[..m]);
            n += m;
        };
        let mut t = [0u8; 16];
        if let Some((_, _, i, _)) = self.dmm.t_excitation() {
            // Estimated sensor current (dmm.rs t_excitation; inferred).
            put(b"Sensor current ~");
            put(dmm::format(&mut t, i * 1e3, 3).as_bytes());
            put(b" mA");
        } else if let Some((cj, _)) = self.dmm.t_cj(u64::MAX) {
            let (v, u) = self.dmm.t_disp(cj);
            put(b"Cold junction ");
            put(dmm::format(&mut t, v, 1).as_bytes());
            put(if u == "\u{b0}F" { b" F" } else { b" C" });
        }
        n
    }

    /// Temperature page, once a second: the info line again when its text
    /// changed (the cold junction follows each thermocouple reading and an
    /// offset step; it stayed as drawn when the page opened). `drawn`: the
    /// whole page was just drawn, only note its text.
    #[inline(never)] // .cold (link-native.x): temperature page, once a second
    pub(super) fn temp_info_tick(&mut self, drawn: bool) {
        let mut b = [0u8; 64];
        let n = self.temp_info_text(&mut b);
        // FNV-1a of the text.
        let h = b[..n].iter().fold(0x811c_9dc5u32, |h, &c| (h ^ c as u32).wrapping_mul(0x0100_0193));
        if h != self.temp_info_h {
            self.temp_info_h = h;
            if !drawn {
                ui::temp_info(core::str::from_utf8(&b[..n]).unwrap_or(""));
            }
        }
    }

    /// Temperature page: the current sensor's offset (C, clamped to
    /// -20..20), redrawing only the value field.
    pub(super) fn set_t_offs(&mut self, c: f32) {
        let k = self.dmm.t_sensor();
        self.dmm.set_t_offs(k, c);
        if self.view == View::Range && self.dmm.hy_mode() == 15 {
            self.tp_key(ui::TK_OFFS, false);
        }
    }

    /// The temperature page is shown.
    #[inline(never)] // size
    pub(super) fn temp_page_on(&self) -> bool {
        self.view == View::Range && self.dmm.hy_mode() == 15
    }

    /// Global temperature unit (Settings > Multimeter, SCPI UNIT:TEMP): a change
    /// restarts the meter like a function change (REL, MIN/MAX, chart and
    /// smoothing hold deg values of the old unit) and converts the
    /// temperature limits, which are kept in the display unit.
    pub fn set_temp_f(&mut self, f: bool) {
        if f == self.dmm.temp_f() {
            return;
        }
        self.dmm.set_temp_f(f);
        let conv = |v: f32| if f { v * 1.8 + 32.0 } else { (v - 32.0) / 1.8 };
        let l = &mut self.meter.lim[crate::meter::lim_slot(15)];
        l.lo = l.lo.map(conv);
        l.hi = l.hi.map(conv);
        if self.dmm.hy_mode() == 15 {
            self.func_changed();
            self.last_raw = None;
        }
    }
}
