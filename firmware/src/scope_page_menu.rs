//! The scope page: the right panel, the generator and REF rows, the keys, the
//! popups and the MF window (methods of `App`, scope_page.rs).

use super::*;

fn gen_freq_step(freq: u32, up: bool) -> u32 {
    let mut decade = 1u32;
    while decade <= freq / 10 && decade < gen::F_MAX {
        decade *= 10;
    }
    let next = if up {
        if freq < decade.saturating_mul(2) { decade.saturating_mul(2) }
        else if freq < decade.saturating_mul(5) { decade.saturating_mul(5) }
        else { decade.saturating_mul(10) }
    } else if freq <= decade {
        if decade >= 10 { decade / 2 * 5 } else { gen::F_MIN }
    } else if freq <= decade.saturating_mul(2) {
        decade
    } else if freq <= decade.saturating_mul(5) {
        decade.saturating_mul(2)
    } else {
        decade.saturating_mul(5)
    };
    next.clamp(gen::F_MIN, gen::F_MAX)
}

impl App {
    // ------------------------------------------------------------ panel, keys

    /// A tap on panel target k (scope_ui::panel_rect): a block's title or
    /// its magnifier (zoom in = the smaller V/div on every block).
    pub(super) fn sp_panel(&mut self, clk: &mut Clock, k: usize, now: u64) {
        let (b, part) = (k / 3, k % 3);
        let zin = part == su::PART_IN;
        let wave = self.scope.wave_on();
        if part == su::PART_TITLE {
            match b {
                // The wave view: CH1 = the coupling note.
                su::BLK_CH1 if wave => self.wave_coupling_note(now),
                su::BLK_CH1 => {
                    self.sp_popup_open(su::Popup::Ch1(0))
                }
                // The wave view: back to the OSC (MCX) input.
                su::BLK_DMM if wave => self.wave_badge_close(clk),
                su::BLK_DMM => {
                    self.sp_popup_open(su::Popup::Dmm(0))
                }
                su::BLK_GEN => {
                    self.sp_popup_open(su::Popup::Gen(0))
                }
                _ => {
                    self.sp_popup_open(su::Popup::Math(0));
                }
            }
            return;
        }
        match b {
            // The wave view: its V/div step list.
            su::BLK_CH1 if wave => self.wave_range_step(zin, now),
            su::BLK_CH1 => {
                // VSTEPS (#202: 2 and 5 mV/div below the 10 mV range).
                let mut st = self.scope.s;
                st.set_vidx(if zin { st.vidx().saturating_sub(1) } else { st.vidx() + 1 });
                self.scope_set(st, now);
            }
            su::BLK_DMM => self.ch2_step(!zin, now),
            su::BLK_GEN => self.gen_step(zin, now),
            _ => {
                // Math scale: FFT dB/div, else the math V/div.
                let m = &mut self.sp.math;
                let step = |v: u8, max: u8| if zin { v.saturating_sub(1) } else { (v + 1).min(max) };
                if m.mode == 5 && !m.vrms {
                    m.db = step(m.db, 12);
                } else {
                    m.vdiv = step(m.vdiv, 21);
                }
                self.sp_math();
                self.sp_settings_changed();
            }
        }
    }

    /// The GEN trace on / off (the GEN block's title, MF > Display, SCPI
    /// GEN:DISP): first on, its V/div starts at CH1's.
    /// CH1 shown / hidden: the graph again from the record.
    pub(super) fn sp_ch1_show(&mut self, on: bool) {
        self.sp.ch1_off = !on;
        self.scope_invalidate();
        self.sp_settings_changed();
    }

    pub(crate) fn gen_trace_set(&mut self, on: bool, now: u64) {
        if on && self.scope.gen_vdiv as usize >= su::VDIV_VAL.len() {
            self.scope.gen_vdiv = vdiv_idx(self.scope.s.vidx(), self.scope.s.probe);
        }
        self.scope.gen_trace = on;
        // The next record is taken without the comparator (or with it
        // again): restart the acquisition.
        let st = self.scope.s;
        self.scope_set(st, now);
        self.scope_invalidate();
        self.sp_settings_changed();
    }

    /// MF > Display Trace: 0 off, 1 GEN, 2 REF (scope_ref.rs). REF with
    /// none held, or tapped again while shown: the gallery, to pick a scope
    /// record (its viewer's REF).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap on the MF popup
    pub(crate) fn sp_trace_set(&mut self, clk: &mut Clock, i: u8, now: u64) {
        let r = crate::scope_ref::r();
        if i == 2 && (!r.ok || r.on) {
            self.sp_popup_close();
            self.gallery_open(clk);
            return;
        }
        r.on = i == 2;
        if self.scope.gen_trace != (i == 1) {
            self.gen_trace_set(i == 1, now);
        } else {
            self.scope_invalidate();
        }
    }

    /// A long press on the RUN / STOP badge (scope_ref.rs): REF from the
    /// screen and the record saved. Running: STOP first (its full
    /// capture), `sp_ref_poll` takes it and runs again after the save.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a long press
    pub(crate) fn sp_ref_req(&mut self, now: u64) {
        if self.scope.wave_on() {
            self.toast(now, crate::cold_str!("REF: CH1 only"), false);
            return;
        }
        if crate::screenshot::busy() || crate::csvlog::writing() || self.sp.ref_pend != 0 {
            self.toast(now, crate::cold_str!("Disk busy, try again"), false);
            return;
        }
        self.beep(now, 100);
        if self.scope.s.run {
            self.sp.ref_pend = 2;
            let mut s = self.scope.s;
            s.run = false;
            self.scope_set(s, now);
        } else {
            self.sp.ref_pend = 1;
        }
    }

    /// Per pass: a REF request whose record is in (the scope stopped):
    /// REF from it, the record saved, and a run resumed after the save
    /// (`sp_csv_poll`).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: after a long press only
    pub(super) fn sp_ref_take(&mut self, now: u64) {
        let resume = self.sp.ref_pend == 2;
        self.sp.ref_pend = 0;
        let rec = self.scope.record();
        let a = self.scope.volts(0.0);
        let b = self.scope.volts(1.0) - a;
        if !crate::scope_ref::take(&rec, a, b) {
            self.toast(now, crate::cold_str!("REF: no record"), false);
            return;
        }
        if self.scope.gen_trace {
            self.gen_trace_set(false, now);
        }
        self.scope_invalidate();
        self.sp.ref_resume = resume;
        self.sp.ref_saving = true;
        self.sp_save_csv(now);
        if !self.scope.hold {
            // Not saved (no disk, busy): REF is held anyway.
            self.sp.ref_saving = false;
            self.sp_ref_resume(now);
        }
    }

    /// The statistics' items (scope_stat.rs): their newest values; a cell
    /// whose selection no longer holds its item hides. Region C, also while
    /// the AD2 stream runs (CH2 on): once per measurement update, a seldom
    /// call (link-native.x).
    #[inline]
    pub(crate) fn sp_stat_push(&mut self) {
        if crate::scope_stat::any() {
            self.sp_stat_push_c();
        }
    }

    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub(super) fn sp_stat_push_c(&mut self) {
        for k in 0..crate::scope_stat::CELLS {
            let c = crate::scope_stat::st().c[k];
            if !c.on {
                continue;
            }
            if k >= self.meas_n || self.meas_sel[k] != c.sel {
                crate::scope_stat::off(k);
                continue;
            }
            let sel = c.sel;
            let id = crate::scope_meas::item(sel);
            let c2 = crate::scope_meas::is_ch2(sel);
            let res = if c2 { &self.meas_res2 } else { &self.meas_res };
            let amps = if c2 && !crate::scope_meas::is_inter(sel) { crate::scope_ch2::store().scale().amps } else { self.sp.ch1_cur };
            crate::scope_stat::push(k, res.v[id as usize], &|b: &mut [u8; 24], x: f32| {
                let n = crate::scope_meas::format_unit(b, id, x, amps).len();
                let p = b[..n].iter().position(|&c| c == b':').map_or(0, |p| p + 1);
                b.copy_within(p..n, 0);
                n - p
            });
        }
    }

    /// After a REF's save: a scope that ran before runs again.
    pub(super) fn sp_ref_resume(&mut self, now: u64) {
        if core::mem::replace(&mut self.sp.ref_resume, false) {
            let mut s = self.scope.s;
            s.run = true;
            self.scope_set(s, now);
        }
    }

    /// The GEN V/div one step (zoom in = smaller).
    pub(super) fn gen_step(&mut self, zin: bool, now: u64) {
        let i = self.gen_vdiv_idx();
        let j = if zin { i.saturating_sub(1) } else { (i + 1).min(su::VDIV_VAL.len() as u8 - 1) };
        if j == i {
            self.toast(now, if zin { "Lowest V/div" } else { "Highest V/div" }, false);
            return;
        }
        self.gen_vdiv_set(j);
    }

    /// The GEN V/div (VDIV_VAL index): its own, CH1's until set.
    pub(crate) fn gen_vdiv_idx(&self) -> u8 {
        if (self.scope.gen_vdiv as usize) < su::VDIV_VAL.len() { self.scope.gen_vdiv } else { vdiv_idx(self.scope.s.vidx(), self.scope.s.probe) }
    }

    pub(crate) fn gen_vdiv_set(&mut self, i: u8) {
        self.scope.gen_vdiv = i.min(su::VDIV_VAL.len() as u8 - 1);
        self.scope.refresh();
        self.scope_invalidate();
        self.sp_settings_changed();
    }

    /// The GEN block's scale ("1V", "500mV").
    pub(super) fn gen_label(&self) -> su::Txt {
        let mut b = su::Buf::new();
        su::vdiv_text(&mut b, self.gen_vdiv_idx(), "V");
        su::Txt::new(b.as_str())
    }

    pub(super) fn sp_key(&mut self, clk: &mut Clock, code: u8) {
        let now = clk.now_ms();
        if self.scope.hold && (code == 1 || code == 2) {
            self.toast(now, "Saving CSV, wait", false);
            return;
        }
        match code {
            0 => self.show(View::Menu, clk),
            1 => {
                let mut s = self.scope.s;
                s.run = !s.run;
                self.scope_set(s, now);
            }
            2 => self.autoset_start(now),
            _ => self.sp_popup_open(su::Popup::Mf(0)),
        }
    }

    // ------------------------------------------------------------ popups

    pub(super) fn sp_popvals(&self) -> su::PopVals {
        let s = &self.scope.s;
        let mut gen_freq = su::Buf::new();
        su::fmt_s125(&mut gen_freq, self.gen.s.freq_hz as f32);
        let mut gen_amp = [0u8; 16];
        let gen_amp = crate::dmm::format(&mut gen_amp, self.gen.s.amp_v, 1);
        let mut gen_amp_txt = su::Buf::new();
        gen_amp_txt.push(gen_amp).push("V");
        su::PopVals {
            meas: self.meas_sel,
            meas_n: self.meas_n as u8,
            roll: self.roll,
            persist: self.sp.persist,
            hires: self.sp.hires,
            decay: self.sp.decay,
            ctr: self.scope.fcnt.want,
            bright: self.sp.bright,
            grid: self.sp.grid,
            rising: s.rising,
            mode: match s.mode {
                scope::TrigMode::Auto => 0,
                scope::TrigMode::Normal => 1,
                scope::TrigMode::Single => 2,
            },
            ac: s.ac,
            probe: probe_idx(s.probe) as u8,
            colour: self.sp.colour,
            ch1_on: !self.sp.ch1_off || self.scope.wave_on(),
            math_colour: self.sp.math.colour,
            math_mode_on: self.sp.math.on,
            pressed_cell: self.sp.pressed_cell,
            math_mode: self.sp.math.mode,
            fft_hz: self.sp.math.hz,
            hz_opts: self.fft_hz_opts().map(|f| {
                let mut b = su::Buf::new();
                if f > 0.0 {
                    su::fmt_hz125(&mut b, f);
                } else {
                    b.push("--");
                }
                su::Txt::new(b.as_str())
            }),
            fft_win: self.sp.math.win,
            fft_vrms: self.sp.math.vrms,
            ttype: s.ttype,
            pcond: s.pcond,
            pwidth: s.pwidth,
            runt_v: self.scope.runt_volts(),
            dec: self.dec_setup_vals(),
            tsrc: s.tsrc,
            gen_trace: self.scope.gen_trace,
            ref_on: crate::scope_ref::shown(),
            cur: self.sp.ch1_cur,
            ch2_on: self.ch2.on,
            ch2_vdiv: self.ch2_label(),
            ch2_func: self.ch2_func_idx(),
            ch2_colour: su::ch2_colour_idx(),
            gen_colour: su::gen_colour_idx(),
            ch2_ac: self.dmm.sub() == 1,
            gen_output: self.gen.s.on,
            gen_wave: self.gen.s.wave,
            gen_freq: su::Txt::new(gen_freq.as_str()),
            gen_amp: su::Txt::new(gen_amp_txt.as_str()),
            meas_src2: self.meas_src2,
            meas_bref: self.sp.meas_bref,
            stat_len: crate::scope_stat::len(),
        }
    }

    pub(crate) fn sp_popup_draw(&mut self) {
        // The box's fills wait for its widgets (lcd.rs "deferred fills").
        crate::lcd::defer_start();
        let v = self.sp_popvals();
        su::draw_popup(self.sp.popup, &v);
    }

    /// Open (or switch) the popup; the CH1 / math label turns grey.
    pub(super) fn sp_popup_open(&mut self, p: su::Popup) {
        self.sp_end_hold(self.now);
        self.sp.popup = p;
        self.sp.list = None;
        self.sp.tb_drawn = (255, false);
        self.sp.rec_drawn = None;
        if !self.redraw {
            // The CH1 / math pill label shows the open popup (0x7bef).
            let m = self.sp_model(self.now);
            su::panel_part(&m, 3 * su::BLK_CH1);
            su::panel_part(&m, 3 * su::BLK_MATH);
            self.sp_popup_draw();
        }
    }

    /// Every popup lies inside the graph frame: the scope page repaints
    /// only that (`sp_uncover`, the next tick); the combined view, whose
    /// popups also cover the meter strip, repaints the whole page.
    #[inline(never)] // region C (link-native.x)
    pub(crate) fn sp_popup_close(&mut self) {
        let grey = match self.sp.popup {
            su::Popup::Ch1(_) => 1,
            su::Popup::Math(_) => 2,
            _ => 0,
        };
        self.sp.popup = su::Popup::None;
        self.sp.pressed_cell = None;
        self.sp.slider = None;
        self.sp.list = None;
        if self.view == View::Scope {
            self.sp.uncover |= 0x80 | grey;
        } else {
            self.redraw = true;
        }
    }

    /// The page after a popup (`sp_popup_close`): the graph and its frame
    /// repainted, the rest by the page's model diff (a popup only stops
    /// the page drawing). The whole page took 262 ms on the device
    /// (DBG:PROF?, 2026-10-26), and the tap's beep lasted as long.
    #[inline(never)] // region C (link-native.x): `tick` checks the flag
    pub(crate) fn sp_uncover(&mut self) {
        let u = core::mem::take(&mut self.sp.uncover);
        if !self.sp_on() || self.sp.covered() {
            return;
        }
        // As `repaint`: a stopped record re-rendered, a screenshot (MF
        // menu "Screenshot" closes it first) after SHOT_SETTLE_MS.
        self.scope_invalidate();
        self.repaint_at = self.now;
        crate::lcd::defer_start();
        let m = self.sp_model(self.now);
        su::uncover(&m, u & 1 != 0, u & 2 != 0);
        self.sp_draw_page();
        self.status_next = 0;
    }

    /// Every gesture while a popup is open (modal).
    pub(super) fn sp_popup_gesture(&mut self, clk: &mut Clock, g: Gesture) -> Option<bool> {
        let now = clk.now_ms();
        let v = self.sp_popvals();
        match g {
            Gesture::KeyDown(0) => {
                self.beep(now, 50);
                self.sp_popup_close();
                self.show(View::Menu, clk);
            }
            Gesture::KeyDown(3) => {
                self.beep(now, 50);
                self.sp_popup_close();
            }
            Gesture::KeyDown(_) => self.beep(now, 50), // RUN / AUTO swallowed
            Gesture::Down(p) => {
                let (x, y) = (p.x as i16, p.y as i16);
                if matches!(self.sp.popup, su::Popup::Tb(_)) && su::TB_SPIN.has(x, y) {
                    // The timebase list: drag scrolls, a still tap picks.
                    self.sp.list = Some(ListTouch { p0: p, y: p.y as i16, far: 0, acc: 0 });
                    gesture::raw_next(true);
                    return Some(true);
                }
                if let su::Popup::Mf(t) = self.sp.popup {
                    match su::mf_hit(t, &v, x, y) {
                        su::MfHit::Cell(i) => {
                            self.sp.pressed_cell = Some(i);
                            self.sp_popup_draw();
                        }
                        h @ (su::MfHit::Bright | su::MfHit::Grid) => {
                            self.sp.slider = Some((h == su::MfHit::Grid) as u8);
                            self.sp_slider(x);
                            gesture::raw_next(true);
                            return Some(true);
                        }
                        _ => {}
                    }
                }
            }
            Gesture::Move(_, p) | Gesture::Drag(_, p, _) if self.sp.slider.is_some() => {
                self.sp_slider(p.x as i16);
                return Some(true);
            }
            Gesture::Move(_, p) | Gesture::Drag(_, p, _) if self.sp.list.is_some() => {
                self.sp_list_move(p);
                return Some(true);
            }
            Gesture::Up(_) => {
                self.sp.slider = None;
                self.sp_list_release(now);
            }
            Gesture::Cancel if self.sp.list.is_some() => {
                // A second finger: the list goes back to the timebase in use.
                self.sp.list = None;
                let tb = self.scope.s.tb as u8;
                self.sp.popup = su::Popup::Tb(tb);
                su::draw_tb(tb);
            }
            Gesture::Tap(p) => {
                self.beep(now, 30);
                let (x, y) = (p.x as i16, p.y as i16);
                let had_press = self.sp.pressed_cell.take().is_some();
                match self.sp.popup {
                    // A toast from the tap (CH2 refused, "Generator is
                    // off", ...) waits for the popup's repaint (`toast_hold`).
                    su::Popup::Mf(t) => {
                        self.toast_hold = true;
                        self.sp_mf_tap(clk, t, su::mf_hit(t, &v, x, y), now);
                        self.sp_toast_release(now);
                    }
                    su::Popup::Ch1(t) => {
                        self.toast_hold = true;
                        self.sp_side_tap(false, t, su::side_hit(false, t, &v, x, y), now);
                        self.sp_toast_release(now);
                    }
                    su::Popup::Math(t) => {
                        self.toast_hold = true;
                        self.sp_side_tap(true, t, su::side_hit(true, t, &v, x, y), now);
                        self.sp_toast_release(now);
                    }
                    su::Popup::Dmm(t) | su::Popup::Gen(t) => {
                        let is_gen = matches!(self.sp.popup, su::Popup::Gen(_));
                        match su::channel_hit(is_gen, t, &v, x, y) {
                            su::SideHit::Tab(i) => self.sp.popup = if is_gen { su::Popup::Gen(i) } else { su::Popup::Dmm(i) },
                            su::SideHit::Close => self.sp_popup_close(),
                            su::SideHit::ChannelColour(i) => {
                                if is_gen { su::set_gen_colour(i); } else { su::set_ch2_colour(i); }
                                self.sp_settings_changed();
                                self.redraw = true;
                            }
                            su::SideHit::ChannelOn(on) => {
                                if is_gen {
                                    if on { self.sp_trace_set(clk, 1, now); } else { self.gen_trace_set(false, now); }
                                } else {
                                    self.ch2_set(clk, on);
                                }
                            }
                            su::SideHit::ChannelFunc(amps) => self.ch2_func(clk, amps),
                            su::SideHit::ChannelCoupling(ac) => self.ch2_coupling(clk, ac),
                            su::SideHit::ChannelToCh1 => {
                                self.sp_popup_close();
                                self.wave_open(clk);
                            }
                            su::SideHit::GenOutput(on) => {
                                let mut s = self.gen.s;
                                s.on = on;
                                self.gen_set(s);
                                self.redraw = true;
                            }
                            su::SideHit::GenWave => {
                                let mut s = self.gen.s;
                                let i = gen::Wave::ALL.iter().position(|&w| w == s.wave).unwrap_or(0);
                                s.wave = gen::Wave::ALL[(i + 1) % gen::Wave::ALL.len()];
                                self.gen_set(s);
                                self.redraw = true;
                            }
                            su::SideHit::GenFreq(up) => {
                                let mut s = self.gen.s;
                                s.freq_hz = gen_freq_step(s.freq_hz, up);
                                self.gen_set(s);
                                self.redraw = true;
                            }
                            su::SideHit::GenAmp(up) => {
                                let mut s = self.gen.s;
                                let i = (s.amp_v * 10.0 + 0.5) as i32;
                                s = s.with_amp((i + if up { 1 } else { -1 }).clamp(0, 30) as f32 / 10.0);
                                self.gen_set(s);
                                self.redraw = true;
                            }
                            _ => {}
                        }
                    }
                    su::Popup::Tb(i) => match su::tb_hit(i, x, y) {
                        su::TbHit::Close => self.sp_popup_close(),
                        su::TbHit::Row(r) => self.sp_tb_pick(r, now),
                        su::TbHit::Inside => {}
                    },

                    su::Popup::None => {}
                }
                if had_press && self.sp.popup != su::Popup::None && !self.redraw {
                    self.sp_popup_draw();
                }
                // DMM / GEN controls change the values shown by both the
                // modal menu and the exposed right-panel blocks. Tab taps
                // also need an immediate draw; unlike CH1 / MATH they do
                // not go through `sp_side_tap`'s repaint path.
                if matches!(self.sp.popup, su::Popup::Dmm(_) | su::Popup::Gen(_)) && !self.redraw {
                    let m = self.sp_model(now);
                    su::panel_part(&m, 3 * su::BLK_DMM);
                    su::panel_part(&m, 3 * su::BLK_GEN);
                    self.sp_popup_draw();
                }
            }
            Gesture::MultiSwipeDown(_) => return None, // screenshot / power-off
            _ => {
                // A touch that ended as no tap releases a pressed cell.
                if self.sp.pressed_cell.take().is_some() && !self.redraw {
                    self.sp_popup_draw();
                }
            }
        }
        Some(false)
    }

    /// One move of a timebase-list touch: whole rows per TB_ROW_PX of
    /// vertical travel once it is a drag; nothing is applied until release.
    pub(super) fn sp_list_move(&mut self, p: Point) {
        let (Some(mut l), su::Popup::Tb(cur)) = (self.sp.list, self.sp.popup) else { return };
        let dy = p.y as i32 - l.y as i32;
        l.y = p.y as i16;
        l.far = l.far.max((p.x as i32 - l.p0.x as i32).abs().max((p.y as i32 - l.p0.y as i32).abs()));
        l.acc += dy;
        if l.far > TAP_TOL {
            let (i, rem) = su::tb_scroll(cur, l.acc);
            l.acc = rem;
            if i != cur {
                self.sp.popup = su::Popup::Tb(i);
                su::draw_tb(i);
            }
        }
        self.sp.list = Some(l);
    }

    /// Release of a timebase-list touch: a still tap picks its row, a drag
    /// applies the row it settled on (one scope_set per pick).
    pub(super) fn sp_list_release(&mut self, now: u64) {
        let (Some(l), su::Popup::Tb(cur)) = (self.sp.list.take(), self.sp.popup) else { return };
        let pick = if l.far <= TAP_TOL {
            match su::tb_hit(cur, l.p0.x as i16, l.p0.y as i16) {
                su::TbHit::Row(r) => r,
                _ => return,
            }
        } else {
            cur
        };
        self.beep(now, 30);
        self.sp_tb_pick(pick, now);
    }

    /// Timebase picked in the list (`su::tb_pick`). A roll-only entry
    /// (beyond 1 s/div, orange) turns Roll on, except in Single (it stays at
    /// the YT maximum, Roll untouched); the list then shows what the scope
    /// took.
    pub(super) fn sp_tb_pick(&mut self, i: u8, now: u64) {
        let mut st = self.scope.s;
        let (i, roll_on) = su::tb_pick(i, self.scope.roll, st.mode == scope::TrigMode::Single);
        if roll_on {
            self.roll = true;
            self.scope.roll = true;
        }
        if i as usize != st.tb || roll_on {
            st.tb = i as usize;
            self.scope_set(st, now);
            self.sp_tb_floor_toast(i as usize, now);
        }
        let tb = self.scope.s.tb as u8;
        self.sp.popup = su::Popup::Tb(tb);
        su::draw_tb(tb);
    }

    pub(super) fn sp_slider(&mut self, x: i16) {
        let val = (su::slider_value(x) * 100.0 + 0.5) as u8;
        match self.sp.slider {
            Some(0) => self.sp.bright = val,
            Some(_) => self.sp.grid = val,
            None => return,
        }
        let v = self.sp_popvals();
        su::mf_display_values(&v);
    }

    /// End of a popup tap (`toast_hold`): its toast now, over the popup
    /// drawn again.
    pub(super) fn sp_toast_release(&mut self, now: u64) {
        self.toast_hold = false;
        if self.toast_later_n != 0 && !self.overlay.is_some_and(|o| o.modal()) {
            self.toast_later_show(now);
        }
    }

    #[inline(never)] // .cold (link-native.x), as su::mf_hit: a tap on the MF popup
    pub(super) fn sp_mf_tap(&mut self, clk: &mut Clock, tab: u8, h: su::MfHit, now: u64) {
        let mut st = self.scope.s;
        match h {
            su::MfHit::Close => {
                self.sp_popup_close();
                return;
            }
            su::MfHit::Outside | su::MfHit::Inside | su::MfHit::Bright | su::MfHit::Grid => return,
            su::MfHit::Tab(t) => {
                if t != tab {
                    let old = su::popup_box(self.sp.popup);
                    self.sp.popup = su::Popup::Mf(t);
                    let new = su::popup_box(self.sp.popup);
                    if let (View::Scope, Some(o), Some(n)) = (self.view, old, new) {
                        // The graph rows (and the panel) the old box
                        // covered and the new one does not, then the new
                        // box over them: the MF box reaches into the
                        // panel, which must not end up over it.
                        let m = self.sp_model(now);
                        su::regraph_rows(&m, n, n.y + n.h, o.y + o.h);
                        self.sp_popup_draw();
                    } else {
                        // The combined view (its popups cover the meter
                        // strip): the whole page, the graph skipping the
                        // new box (sp_draw_page).
                        self.redraw = true;
                    }
                }
                return;
            }
            su::MfHit::Cell(i) => {
                // The channel picked with the Source cell (opendm40); an
                // inter-channel item: CH1 to REF with the "vs" cell's REF.
                let flag = if i >= crate::scope_meas::INTER { self.sp.meas_bref } else { self.meas_src2 };
                let i = if flag { i | crate::scope_meas::CH2 } else { i };
                // Refuse a duplicate or a 6th item silently (stock: 5th).
                if self.meas_n < crate::scope_meas::MAX_SEL && !self.meas_sel[..self.meas_n].contains(&i) {
                    self.meas_sel[self.meas_n] = i;
                    self.meas_n += 1;
                    self.cursors_from_selection();
                    // A stopped scope: one more frame measures the new CH2
                    // item (running: the next 300 ms result does).
                    if crate::scope_meas::is_ch2(i) {
                        self.scope.refresh();
                    }
                }
            }
            su::MfHit::SelCell(k) => {
                let k = k as usize;
                if k < self.meas_n {
                    self.meas_sel.copy_within(k + 1..self.meas_n, k);
                    self.meas_n -= 1;
                    self.cursors_from_selection();
                }
            }
            su::MfHit::MeasSrc => {
                self.meas_src2 = !self.meas_src2;
            }
            su::MfHit::MeasVs => {
                self.sp.meas_bref = !self.sp.meas_bref;
            }
            su::MfHit::StatStep(up) => {
                // 2, 5, 10, 20, 50, 100 values.
                const L: [u8; 6] = [2, 5, 10, 20, 50, 100];
                let l = crate::scope_stat::len();
                let i = L.iter().position(|&x| x >= l).unwrap_or(5);
                let j = if up { (i + 1).min(5) } else { i.saturating_sub(1) };
                crate::scope_stat::set_len(L[j]);
                self.sp_settings_changed();
            }
            su::MfHit::Clear => {
                self.meas_n = 0;
                self.cursors_from_selection();
            }
            su::MfHit::Default => {
                self.meas_sel[..4].copy_from_slice(&crate::scope_meas::DEFAULT_SEL);
                self.meas_n = 4;
                self.cursors_from_selection();
            }
            su::MfHit::Roll(on) => {
                self.roll = on;
                self.scope.roll = on;
                // Stock: roll on with a slower index enters roll at 22.
                self.scope_set(st, now);
            }
            su::MfHit::HiRes(on) => {
                self.sp.hires = on;
                self.sp_settings_changed();
            }
            su::MfHit::Decay(up) => {
                let n = crate::scope_dpo::DECAY_MS.len() as u8;
                self.sp.decay = if up { (self.sp.decay + 1).min(n - 1) } else { self.sp.decay.saturating_sub(1) };
                self.sp_settings_changed();
            }
            su::MfHit::Persist(i) => {
                self.sp.persist = i.min(if crate::scope_dpo::ENABLED { 5 } else { 3 });
                self.sp_settings_changed();
            }
            su::MfHit::Rising(r) => {
                st.rising = r;
                self.scope_set(st, now);
            }
            su::MfHit::TType(t) => {
                st.ttype = t.min(2);
                if t == crate::trigsoft::RUNT && (st.runt_row - st.trig_row).abs() < 10 {
                    // A second level 2 div above the first (below at the top).
                    st.runt_row = if st.trig_row >= 80 { st.trig_row - 70 } else { st.trig_row + 70 };
                }
                self.scope_set(st, now);
                // The page height is the same, the rows below change.
            }
            su::MfHit::TSrc(t) => {
                // Not a channel that is off (owner 2026-11-03): the source
                // stays, a toast says why.
                let t = t.min(scope::TSRC_CH2);
                if t == scope::TSRC_GEN && !self.gen.s.on {
                    self.toast(now, "Generator is off", false);
                } else if t == scope::TSRC_CH2 && !self.ch2.on {
                    self.toast(now, "CH2 (DMM) is off", false);
                } else {
                    st.tsrc = t;
                    self.scope_set(st, now);
                }
            }
            su::MfHit::Ch2Step(up) => {
                self.ch2_step(up, now);
            }
            su::MfHit::Trace(i) => self.sp_trace_set(clk, i, now),
            su::MfHit::Ctr(on) => {
                // The next acquisition is a software-triggered one
                // (scope.rs `hw`); fcnt_poll starts the counter after it.
                self.scope.fcnt.want = on;
                self.scope_set(st, now);
                self.sp_settings_changed();
            }
            su::MfHit::PCond(c) => {
                st.pcond = c.min(2);
                self.scope_set(st, now);
            }
            su::MfHit::Width(up) => {
                st.pwidth = crate::trigsoft::width_step(st.pwidth, up);
                self.scope_set(st, now);
            }
            su::MfHit::Mode(m) => {
                st.mode = [scope::TrigMode::Auto, scope::TrigMode::Normal, scope::TrigMode::Single][m.min(2) as usize];
                st.run = true;
                self.scope_set(st, now);
            }
            su::MfHit::PriScr => {
                // Close first: the screenshot shows the page (opendm40).
                self.sp_popup_close();
                self.shot_request(now);
                return;
            }
            su::MfHit::SaveCsv => {
                self.sp_popup_close();
                self.sp_save_csv(now);
                return;
            }
            su::MfHit::ZeroCal => {
                self.sp_popup_close();
                self.sp_zero_start(now);
                return;
            }
            su::MfHit::Dec(h) => {
                self.dec_setup_tap(clk, h, now);
                return;
            }

        }
        let _ = clk;
        self.sp_popup_draw();
    }

    pub(super) fn sp_side_tap(&mut self, math: bool, tab: u8, h: su::SideHit, now: u64) {
        let mut st = self.scope.s;
        match h {
            su::SideHit::Close => {
                self.sp_popup_close();
                return;
            }
            su::SideHit::Inside => return,
            su::SideHit::Tab(t) => {
                if t == tab {
                    return;
                }
                self.sp.popup = if math { su::Popup::Math(t) } else { su::Popup::Ch1(t) };
            }
            su::SideHit::Coupling(c) => {
                st.ac = c == 1;
                self.scope_set(st, now);
            }
            su::SideHit::Probe(i) => {
                st.probe = scope::PROBES[(i as usize).min(12)];
                self.scope_set(st, now);
            }
            su::SideHit::Type(i) => {
                if (i == 1) != self.sp.ch1_cur {
                    self.sp.ch1_cur = i == 1;
                    // The new unit on the V/div, the level badge, the
                    // measurements and the frame's cursor readouts.
                    self.scope.refresh();
                    self.sp_settings_changed();
                }
            }
            su::SideHit::Colour(i) => self.sp.colour = i.min(su::NPAL as u8 - 1),
            su::SideHit::MathMode(md) => {
                if md != self.sp.math.mode {
                    self.sp.math.mode = md;
                    self.sp_math_changed(true);
                }
            }
            su::SideHit::MathColour(i) => self.sp.math.colour = i.min(su::NPAL as u8 - 1),
            su::SideHit::Ch1On(on) => {
                if on == self.sp.ch1_off {
                    self.sp_ch1_show(on);
                    let m = self.sp_model(now);
                    su::panel_part(&m, 3 * su::BLK_CH1);
                }
            }
            su::SideHit::MathOn(on) => {
                if on != self.sp.math.on {
                    self.sp.math.on = on;
                    self.sp_math_changed(true);
                    self.sp_settings_changed();
                    let m = self.sp_model(now);
                    su::panel_part(&m, 3 * su::BLK_MATH);
                }
            }
            su::SideHit::ChannelColour(_) | su::SideHit::ChannelOn(_) | su::SideHit::ChannelFunc(_)
            | su::SideHit::ChannelCoupling(_) | su::SideHit::ChannelToCh1 => return,
            su::SideHit::GenOutput(_) | su::SideHit::GenWave | su::SideHit::GenFreq(_) | su::SideHit::GenAmp(_) => return,
            su::SideHit::HzDiv(i) => {
                self.sp.math.hz = i.min(3);
                self.sp_math();
            }
            su::SideHit::Window(i) => {
                if i != self.sp.math.win {
                    self.sp.math.win = i.min(5);
                    self.sp_math_changed(true);
                }
            }
            su::SideHit::Unit(i) => {
                self.sp.math.vrms = i == 1;
                self.sp_math();
            }
        }
        self.sp_popup_draw();
    }
}
