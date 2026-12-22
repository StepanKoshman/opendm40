//! Gestures, keys and the taps on the multimeter page (app.rs `App`).

use super::*;

impl App {
    /// Combined view: open (or keep open) the DMM function band.
    pub(super) fn band_open(&mut self, now: u64) {
        if self.band_until == 0 {
            self.pw_btn_glyph();
            ui::set_cpl_auto(self.dmm.cpl_auto());
            ui::set_sub_mem(self.dmm.sub_mem());
            ui::func_band(self.dmm.button(), self.dmm.shown_mode(), self.dmm.sub() == 2, self.dmm.ohm_var() == 1);
        }
        self.band_until = now + BAND_MS;
    }

    /// Close the function band: repaint the panel and the graph under it.
    pub(super) fn band_close(&mut self) {
        if self.band_until == 0 {
            return;
        }
        self.band_until = 0;
        if self.view == View::DmmScope {
            self.redraw = true;
        }
    }

    /// REL on/off (DMM page REL box, combined-view badge column), with the
    /// range hold while it is on.
    pub(super) fn rel_toggle(&mut self, now: u64) {
        if self.meter.rel_active() {
            self.meter.rel_off();
            self.dmm.hold_range(false);
            self.beep(now, 300);
        } else if self.meter.rel_on(self.last_raw.as_ref()) {
            self.dmm.hold_range(self.dmm.hy_mode() <= 10 || self.dmm.hy_mode() == 14);
        }
        self.dmm_view.invalidate();
        self.chart_dirty = true;
        self.draw_reading();
    }

    /// DMM page rate chip tap: the next FR-05 conversion rate, in the same
    /// order as a tap on the value (`next_rate`: FAST -> MED -> SLOW ->
    /// FAST). Where the rate changes nothing (AC, Hz, capacitance, ...) a
    /// low beep and no change: the chip shows "n/a" there.
    pub(super) fn rate_cycle(&mut self, now: u64) {
        if !self.dmm.rate_applies() {
            self.beep(now, 300);
            return;
        }
        self.dmm.set_rate(next_rate(self.dmm.rate()));
        self.chart_dirty = true;
    }

    /// Owner: a tap on the main value switches the resolution, fewer digits
    /// = faster. The steps are the FR-05 rates, in resolution order
    /// FAST -> MED -> SLOW -> FAST, with what they really give here (dmm.rs
    /// FR-05 tables, `rate_period` / `rate_window`): one reading per AD1
    /// conversion; FAST 60000 counts (DC 10/s); MED / SLOW the steady
    /// conversions averaged where the range has the +1 digit (600000
    /// counts, the last digit small). A toast says which (1.5 s;
    /// ui::rate_toast: the readings/s as the rate chip shows them and the
    /// averaging window). No rate choice (AC, Hz, cap, temperature, AC+DC):
    /// low beep + toast.
    /// The page under a toast is not drawn until it goes (`tick`), so the
    /// rate chip (the new name, "--/s" until readings at the new rate are
    /// measured: Dmm::set_rate) and the readout without the old rate's
    /// extra digit are drawn here, before the toast (device check of
    /// 0.2.1: the chip said the old rate while the toast said the new one).
    #[inline(never)] // .cold (link-native.x): a tap
    pub(super) fn resolution_cycle(&mut self, now: u64) {
        if !self.dmm.rate_applies() {
            self.beep(now, 300);
            self.toast(now, "Fixed rate in this function", false);
            return;
        }
        let r = next_rate(self.dmm.rate());
        self.dmm.set_rate(r);
        self.chart_dirty = true;
        if self.view == View::Dmm {
            // The averaging window restarts (no extra digit in FAST, nor
            // before AVG_FULL conversions at MED / SLOW); a HOLD / AutoHold
            // capture keeps its value as it is.
            if let Some(mut rd) = self.shown_reading().filter(|_| matches!(self.meter.hold_state(), 0 | 2)) {
                rd.main.ext = false;
                self.dmm_view.ext_slot = self.dmm.ext_possible();
                self.dmm_view.reading(&rd, self.meter.hold_state(), self.meter.verdict());
            }
            ui::rate_chip(&mut self.chart_cache, ui::RateChip { rate: r as u8, period_ms: 0, applies: true });
        }
        let (n, ext) = self.dmm.rate_info(r);
        let mut b = [0u8; 40];
        let s = ui::rate_toast(&mut b, r as u8, self.dmm.rate_period_ms(r), n, ext);
        self.toast(now, s, true);
    }

    /// DMM function button `i` (DMM page row, combined-view band): as the
    /// stock function bar, a second tap on the current button cycles its
    /// sub-mode; then the common function-change path (`func_changed`, as
    /// `select_func`).
    pub(super) fn press_func(&mut self, clk: &mut Clock, i: usize) {
        if Button::ALL[i] == Button::Power {
            // Active: Dmm::press cycles the coupling (as V / A their DC / AC /
            // AC+DC). Else the wiring dialog until it was confirmed once (owner: no
            // nagging; MF > Power Settings > Wiring shows it again).
            if !self.dmm.pw.on && !self.dmm.pw.wired {
                // From the combined view's band too: the dialog over the
                // DMM page (Cancel leaves the DMM page shown).
                if self.view != View::Dmm {
                    self.show(View::Dmm, clk);
                }
                self.pw_open_entry(clk.now_ms());
                return;
            }
        }
        self.dmm.press(clk, Button::ALL[i]);
        self.func_changed();
        self.last_raw = None;
    }

    /// Handle a gesture. Returns true when the app takes the touch (a
    /// touch-down or drag in the scope graph): the caller then tells the
    /// tracker (`gesture::Tracker::capture`), so its release is never a view
    /// swipe or a tap (../docs/history/scope-ui-plan.md §2.6).
    pub fn gesture(&mut self, clk: &mut Clock, g: Gesture) -> bool {
        let now = clk.now_ms();
        self.last_input = now;
        // Danger alarm (doc 4.10): silenced for this event by a tap on the
        // alert's badge (that tap is the alarm's: nothing else happens) or
        // toast (which closes, as any toast tap), or by any side key (which
        // still does its job: stock keys always act). Before the lock /
        // dim / screenshot gates: silencing is always allowed.
        if self.alarm.sounding() {
            let k = self.alarm_hit(&g);
            if k != 0 && self.alarm.silence() && k == 2 {
                return false;
            }
        }
        // A scope-page drag / pinch whose end would be swallowed below (a
        // screenshot, the lock, an overlay): end it now, so the acquisition
        // is not left held and no stale pinch survives (review 7389e8a B1).
        let blocked = crate::screenshot::frozen() || self.locked || self.overlay.is_some();
        if blocked && matches!(g, Gesture::PinchEnd(_) | Gesture::Up(_) | Gesture::Cancel | Gesture::KeyDown(_)) {
            self.sp_end_hold(now);
        }
        if crate::screenshot::frozen() && !matches!(g, Gesture::KeyUp(_)) {
            return false;
        }
        if self.locked {
            return false;
        }
        if self.dimmed {
            self.dimmed = false;
            backlight(self.backlight);
            // In progress: a touch-down / key-down (or a touch that began
            // before the dim) whose release is still to come. A finished
            // event (DBG:TAP / DBG:SWIPE inject a bare Tap / swipe) leaves
            // only the time window.
            let open = !matches!(
                g,
                Gesture::Tap(_) | Gesture::Up(_) | Gesture::SwipeLeft | Gesture::SwipeRight | Gesture::SwipeUp | Gesture::SwipeDown
                    | Gesture::KeyUp(_) | Gesture::MultiSwipeDown(_) | Gesture::PinchEnd(_) | Gesture::Cancel
            );
            self.wake_gate = Some((now, open));
        }
        // Wake gate: the waking touch / key and anything within
        // WAKE_GATE_MS of it only woke the screen; the idle timers restarted
        // (last_input above), as stock.
        if let Some((t, open)) = self.wake_gate {
            let start = matches!(g, Gesture::Down(_) | Gesture::KeyDown(_));
            if now < t + WAKE_GATE_MS || (open && !start) {
                return false;
            }
            self.wake_gate = None;
        }
        // A toast is not modal (owner's decision after device check f6c6e05:
        // the "AC voltage here: use AC V?" hint took the first V tap): a touch
        // on its box is for the toast (a tap there dismisses it); any other
        // touch, swipe or side key dismisses it and goes on to the page.
        if matches!(self.overlay, Some(crate::dialog::Overlay::Toast { .. })) {
            let at = match g {
                Gesture::Down(p) | Gesture::Tap(p) | Gesture::LongPress(p) | Gesture::Up(p) => Some(p),
                Gesture::Drag(s, _, _) | Gesture::Move(s, _) => Some(s),
                _ => None,
            };
            if at.is_some_and(|p| crate::dialog::toast_hit(p.x, p.y)) {
                if matches!(g, Gesture::Tap(_)) {
                    self.overlay_close();
                }
                return false;
            }
            self.overlay_close();
        }
        // A modal overlay takes every gesture: the confirm's buttons, any side
        // key cancels it.
        if let Some(o) = self.overlay {
            match (o, g) {
                (crate::dialog::Overlay::PowerOff { .. }, Gesture::Tap(p)) => match crate::dialog::power_off_hit(p.x, p.y) {
                    Some(true) => {
                        backlight(0);
                        self.persist_now();
                        power_off();
                    }
                    Some(false) => self.overlay_close(),
                    None => {}
                },
                (crate::dialog::Overlay::PowerEntry { .. }, Gesture::Tap(p)) => match ui::pw::entry_hit(p.x, p.y) {
                    Some(true) => self.pw_enter(clk),
                    Some(false) => self.overlay_close(),
                    None => {}
                },
                #[cfg(feature = "vdisk")]
                (crate::dialog::Overlay::FwInstall { .. }, Gesture::Tap(p)) => {
                    if let Some(yes) = crate::dialog::power_off_hit(p.x, p.y) {
                        crate::vwrite::answer(yes);
                        self.overlay_close();
                        if yes {
                            self.toast(now, "Installing firmware...", true);
                        }
                    }
                }
                #[cfg(feature = "vdisk")]
                (crate::dialog::Overlay::FwInstall { .. }, Gesture::KeyDown(_)) => {
                    crate::vwrite::answer(false);
                    self.overlay_close();
                }
                (crate::dialog::Overlay::EnergyReset { .. }, Gesture::Tap(p)) => match crate::dialog::power_off_hit(p.x, p.y) {
                    Some(true) => {
                        self.overlay_close();
                        self.dmm.pw.energy_reset();
                        self.beep(now, 300);
                        self.chart_dirty = true;
                    }
                    Some(false) => self.overlay_close(),
                    None => {}
                },
                (crate::dialog::Overlay::FuseCheck { stage, .. }, Gesture::Tap(p)) => match (stage, crate::dialog::fuse_hit(p.x, p.y)) {
                    // Start / Again.
                    (0, Some(true)) | (2, Some(false)) => {
                        self.dmm.fuse_start(clk);
                        self.fuse_dialog(now, 1);
                    }
                    (1, Some(false)) => {
                        self.dmm.fuse_cancel(clk);
                        self.func_changed();
                        self.overlay_close();
                    }
                    (0, Some(false)) | (2, Some(true)) => self.overlay_close(),
                    _ => {}
                },
                // Zero... / V cal... (Power Settings): Start runs the job.
                (crate::dialog::Overlay::PowJob { job, .. }, Gesture::Tap(p)) => match crate::dialog::fuse_hit(p.x, p.y) {
                    Some(true) => {
                        self.overlay_close();
                        if job == crate::dmm::pw::JOB_ZERO {
                            self.dmm.pw_zero_start(clk);
                        } else {
                            self.dmm.pw_vcal_start(clk);
                        }
                    }
                    Some(false) => self.overlay_close(),
                    None => {}
                },
                (crate::dialog::Overlay::FuseCheck { .. }, Gesture::KeyDown(_)) => {
                    self.dmm.fuse_cancel(clk);
                    self.func_changed();
                    self.overlay_close();
                }
                (crate::dialog::Overlay::PowerOff { .. } | crate::dialog::Overlay::PowerEntry { .. } | crate::dialog::Overlay::EnergyReset { .. } | crate::dialog::Overlay::PowJob { .. }, Gesture::KeyDown(_)) => {
                    self.overlay_close()
                }
                _ => {}
            }
            return false;
        }
        if self.view == View::Decode {
            if let Some(c) = self.log_gesture(clk, g) {
                return c;
            }
        }
        // The stock-replica scope page owns its touches and keys.
        if self.sp_on() {
            if let Some(c) = self.sp_gesture(clk, g) {
                return c;
            }
        }
        let mut captured = false;
        // Temperature page pressed feedback (the keypad's rule below).
        if self.temp_page_on() {
            let k = self.dmm.t_sensor();
            match g {
                Gesture::Down(p) => {
                    if let Some(c) = self.tp_pressed.take() {
                        self.tp_key(c, false);
                    }
                    self.tp_pressed = ui::temp_hit(k, p.x, p.y);
                    if let Some(c) = self.tp_pressed {
                        self.tp_key(c, true);
                    }
                }
                Gesture::Drag(_, p, _) | Gesture::Move(_, p) if ui::temp_hit(k, p.x, p.y) == self.tp_pressed => {}
                _ => {
                    if let Some(c) = self.tp_pressed.take() {
                        self.tp_key(c, false);
                    }
                }
            }
        }
        // Keypad pressed-key feedback (ui-review #11): the key under the
        // finger is drawn pressed from touch-down until the touch ends.
        if self.view == View::Keypad {
            match g {
                Gesture::Down(p) => {
                    if let Some(c) = self.kp_pressed.take() {
                        self.kp_key(c, false);
                    }
                    self.kp_pressed = ui::keypad_hit(self.kp_kind(), p.x, p.y);
                    if let Some(c) = self.kp_pressed {
                        self.kp_key(c, true);
                    }
                }
                // A finger rolled off the key (its release may emit
                // nothing): unpress; still on it: keep.
                Gesture::Drag(_, p, _) | Gesture::Move(_, p) if ui::keypad_hit(self.kp_kind(), p.x, p.y) == self.kp_pressed => {}
                _ => {
                    if let Some(c) = self.kp_pressed.take() {
                        self.kp_key(c, false);
                    }
                }
            }
        }
        // The same rule on the menu tiles, list-page rows / stepper keys and
        // the generator boxes (app_press.rs).
        self.press_gesture(&g);
        match g {
            // Global gestures (UF-17 / UF-18), any view.
            Gesture::MultiSwipeDown(3) => self.shot_request(now),
            // One finger down the DMM page: start / stop the CSV recording.
            Gesture::SwipeDown if self.view == View::Dmm => self.rec_toggle(now),
            Gesture::MultiSwipeDown(2) => {
                self.overlay = Some(crate::dialog::Overlay::PowerOff { until: now + crate::dialog::CONFIRM_MS });
                self.redraw = true;
                crate::dialog::power_off();
                self.beep(now, 50);
            }
            Gesture::KeyDown(c) => {
                self.beep(now, 50);
                self.key(clk, c);
            }
            Gesture::KeyUp(1) if self.run_key == 1 => self.run_down = None,
            // AUTO released before RUN_LONG_MS: the short press.
            Gesture::KeyUp(2) if self.run_key == 2 && self.run_down.take().is_some() => self.auto_key_end(clk, false),
            Gesture::Tap(_) | Gesture::SwipeLeft | Gesture::SwipeRight if self.view == View::Gallery => {
                if matches!(g, Gesture::Tap(_)) {
                    self.beep(now, 30);
                }
                if crate::gallery::get().touch(g) == crate::gallery::Out::Exit {
                    self.show(View::Menu, clk);
                }
            }
            Gesture::SwipeLeft | Gesture::SwipeRight if !is_page(self.view) => {
                let i = View::CYCLE.iter().position(|&v| v == self.view).unwrap_or(0);
                let n = View::CYCLE.len();
                let j = if g == Gesture::SwipeLeft { (i + 1) % n } else { (i + n - 1) % n };
                self.show(View::CYCLE[j], clk);
            }
            Gesture::Tap(p) => {
                self.beep(now, 30);
                self.tap(clk, p.x, p.y);
                // Pressed feedback kept through the tap (app_press.rs).
                if self.pressed.is_some() {
                    self.press_after_tap();
                }
            }
            // Long press on the Range page's Null: the reading into the
            // active cell (`ohm_null_tap`).
            Gesture::LongPress(p) if self.view == View::Range && self.dmm.button() == Button::Ohm && ui::range_hit(Button::Ohm, None, p.x, p.y) == Some(Err(8)) => {
                captured = true;
                self.ohm_null_tap(now, true);
                self.redraw = true;
            }
            // Long press on the temperature correction page (tcorpage.rs):
            // T0 = now, the shunt's measured set.
            Gesture::LongPress(p) if self.view == View::Tcor => {
                captured = true;
                self.tcor_tap(clk, p.x, p.y, true);
            }
            // Long press on a kept version: its delete question (fwlist.rs).
            Gesture::LongPress(p) if self.view == View::Firmware => {
                self.device_tap(clk, p.y, true);
                captured = true;
            }
            // Long press on the A button: the inrush page (app_inrush.rs).
            Gesture::LongPress(p) if self.view == View::Dmm && p.y >= ui::BTN_Y && ui::button_hit(p.x, p.y) == Some(1) => {
                captured = true;
                self.inrush_go(clk, true);
            }
            // Power meter: a long press on the energy readout (aux2) or the
            // side column asks to reset the energy.
            Gesture::LongPress(p) if self.view == View::Dmm && self.dmm.pw.on && ((p.x >= 402 && (175..279).contains(&p.y)) || ui::pw::energy_hit(p.x, p.y)) => {
                captured = true;
                self.pw_long_side(now);
            }
            Gesture::LongPress(p) if self.view == View::Dmm && self.dmm.pw.on && ui::HIST_HIT.contains(&p.y) => captured = true,
            Gesture::LongPress(p) if self.view == View::Dmm && !self.dmm_view.bar_on && ui::HIST_HIT.contains(&p.y) => {
                captured = true;
                self.hist_n = 0;
                self.beep(now, 300);
                ui::history(&self.hist, 0, 0);
            }
            Gesture::LongPress(p) if self.view == View::Dmm && p.x >= 402 && (175..279).contains(&p.y) => {
                captured = true;
                // MIN/MAX/AVG column (REL box included): reset the statistics
                // (UF-35; distinct from the history-row clear above).
                self.meter.stats.clear();
                self.beep(now, 300);
                self.chart_dirty = true;
            }
            _ => {}
        }
        captured
    }

    #[inline(never)] // .cold (link-native.x): on a key press
    pub(super) fn key(&mut self, clk: &mut Clock, code: u8) {
        let now = clk.now_ms();
        match code {
            0 if self.band_until != 0 => self.band_close(),
            0 if self.view == View::Gallery => {
                if crate::gallery::get().back() == crate::gallery::Out::Exit {
                    self.show(View::Menu, clk);
                }
            }
            0 => {
                // Walk one step up the page tree, not straight to the
                // instrument: Settings -> Menu -> instrument.
                // The old code sent every menu page to back_view, so the back
                // key in Settings skipped their parent. Device -> the main
                // menu: on the stock, Device is a section of the one Settings
                // screen, and MENU there leaves Settings (device check 519fb8a:
                // MENU on Device returned to Settings 3/3 of the old pages, where the next
                // "menu" tap changed the USB disk row). Range / Keypad still
                // pop to the view they were opened from.
                let v = match self.view {
                    View::Device => View::Menu,
                    View::Firmware => View::Device,
                    View::Tcor => View::Settings,
                    View::Settings => View::Menu,
                    View::Keypad if self.kp_dmm() => self.kp_back(),
                    View::Record => self.rec_back,
                    View::Limits => self.limits_back(),
                    View::GenMod => View::Gen,
                    View::Menu | View::Range | View::Keypad | View::Inrush => self.back_view,
                    _ => View::Menu,
                };
                self.show(v, clk);
            }
            1 => match self.view {
                // The inrush page: RUN = Arm / Cancel.
                View::Inrush => self.inrush_button(clk),
                View::Gen | View::GenMod => {
                    let mut st = self.gen.s;
                    st.on = !st.on;
                    self.gen_set(st);
                }
                // (The scope page handles its own keys: scope_page.rs.)
                _ => {
                    let h = !self.meter.hold;
                    self.meter.set_hold(h);
                    self.dmm_view.invalidate();
                    if matches!(self.view, View::Dmm | View::DmmScope) {
                        self.run_down = Some(now);
                        self.run_key = 1;
                    }
                }
            },
            // The inrush page holds the 10 A range: no autorange.
            2 if self.view == View::Inrush => self.beep(now, 300),
            // The generator's Signal page (and its keypad) has no AUTO
            // function: the key does nothing there (it used to set the
            // DMM's autorange).
            2 if matches!(self.view, View::Gen | View::GenMod) || (self.view == View::Keypad && !self.kp_dmm()) => {}
            // V / A / ohm: the range step on release, the autorange when held
            // (auto_key_end).
            2 if !self.dmm.pw.on && matches!(self.dmm.button(), Button::Volt | Button::Amp | Button::Ohm | Button::Cap) => {
                self.run_down = Some(now);
                self.run_key = 2;
            }
            2 => {
                self.meter.rel_off();
                self.meter.set_hold(false);
                let was = self.dmm.is_auto();
                self.dmm.auto_key(clk);
                self.auto_entered(was);
                self.dmm_view.invalidate();
            }
            _ => match self.view {
                // Power meter: its Power Settings page (View::Range).
                View::Dmm | View::DmmScope if self.has_range_page() => self.show(View::Range, clk),
                // No range page (continuity / diode, frequency): the Hold &
                // Limits page.
                View::Dmm | View::DmmScope => self.show(View::Limits, clk),
                View::Range | View::Limits | View::Record | View::Inrush => {
                    let v = self.back_view;
                    self.show(v, clk)
                }
                _ => {}
            },
        }
    }

    /// AUTO in V / A / ohm / capacitance, released (`long` false) or held RUN_LONG_MS.
    /// Short: in autorange the current range becomes the manual one; in a
    /// manual range the next higher one (the MF page's order, 60 mV and
    /// 60 ohm included), the highest wrapping to the lowest. Long: the
    /// default autorange (V: AUTO+, A and ohm: AUTO). Both release HOLD and
    /// REL as before; AutoHold stays as it is.
    #[inline(never)]
    pub(super) fn auto_key_end(&mut self, clk: &mut Clock, long: bool) {
        let now = clk.now_ms();
        let b = self.dmm.button();
        // The function changed while the key was held: nothing.
        if self.dmm.pw.on || !matches!(b, Button::Volt | Button::Amp | Button::Ohm | Button::Cap) {
            return;
        }
        self.meter.rel_off();
        self.meter.set_hold(false);
        let item = if long {
            self.beep(now, 200);
            if b == Button::Volt { Some(255) } else { None }
        } else {
            let items = ui::range_items(b);
            let manual = |i: usize| items.get(i).and_then(|it| it.1).filter(|&c| c != 255);
            let n = (0..items.len()).take_while(|&i| manual(i).is_some()).count();
            let cur = self.range_sel_manual();
            // The items before AUTO, in a ring; from one after it (ohm
            // 600 Mohm, experimental) back to the first.
            let i = match cur {
                Some(i) if !self.dmm.is_auto() => if i + 1 < n { i + 1 } else { 0 },
                Some(i) => i,
                None => 0,
            };
            manual(i)
        };
        // Held into AUTO: the placeholder (AUTO, dashes) at once, as the
        // range page's AUTO item and RES:RANG:AUTO do; before, the last
        // manual reading stayed with MANU until the next conversion.
        let was = self.dmm.is_auto();
        self.dmm.set_range(clk, item);
        self.auto_entered(was);
        self.dmm_view.invalidate();
        self.redraw |= matches!(self.view, View::Range | View::Limits);
    }

    /// A tap on the modulation page (View::GenMod): Back, the mode (Off /
    /// AM / FM), the three keypads.
    #[inline(never)] // .cold (link-native.x): the generator pages, no stream
    pub(super) fn gen_mod_tap(&mut self, clk: &mut Clock, y: u16) {
        if ui::title_back_hit(y) {
            self.show(View::Gen, clk);
            return;
        }
        match ui::list_hit(y, ui::MOD_ROWS.len()) {
            Some(0) => {
                let mut st = self.gen.s;
                let k = gen::Mod::ALL.iter().position(|&m| m == st.modu).unwrap_or(0);
                st.modu = gen::Mod::ALL[(k + 1) % 3];
                self.gen_set(st);
            }
            Some(1) => self.kp_open(KP_MOD_F, clk),
            Some(2) => self.kp_open(KP_AM_D, clk),
            Some(3) => self.kp_open(KP_FM_DEV, clk),
            _ => {}
        }
    }

    #[inline(never)] // .cold (link-native.x): on a tap
    pub(super) fn tap(&mut self, clk: &mut Clock, x: u16, y: u16) {
        let now = clk.now_ms();
        if self.dmm.pw.on && self.pw_tap(clk, x, y) {
            return;
        }
        match self.view {
            // REL button (stock (402,205,76,38); 36 high since SD, ui::chart).
            View::Dmm if x >= 402 && (205..241).contains(&y) => self.rel_toggle(now),
            View::Dmm if x >= 402 && (175..279).contains(&y) => {
                // MIN/MAX/AVG column outside the REL box: start / stop a
                // recording session. Starting clears the statistics; while it
                // runs the idle shutdown is off (FR-02). Long press = reset.
                let on = !self.meter.stats.rec;
                if on {
                    self.meter.stats.clear();
                }
                self.meter.stats.rec = on;
                self.chart_dirty = true;
            }
            View::Dmm if !self.dmm_view.bar_on && ui::HIST_HIT.contains(&y) => {
                // History row: record the shown value (not OL). While HOLD
                // (or an AutoHold capture) that is the frozen value (UF-27:
                // owners hold a reading, then store it).
                if let Some(r) = self.meter.shown().copied() {
                    if !r.main.ol {
                        let i = if self.hist_n < 5 { self.hist_n } else { (self.hist_new + 1) % 5 };
                        self.hist[i] = (r.main.v, r.main.dec, r.main.unit);
                        self.hist_n = (self.hist_n + 1).min(5);
                        self.hist_new = i;
                        ui::history(&self.hist, self.hist_n, self.hist_new);
                    }
                }
            }
            View::Gallery => {} // gestures go to gallery::touch (App::gesture)
            View::Inrush => self.inrush_tap(clk, x, y),
            // (The frame log handles its own taps: app_log.rs.)
            View::Decode => {}
            View::Device | View::Firmware => self.device_tap(clk, y, false),
            View::Tcor => self.tcor_tap(clk, x, y, false),
            View::Keypad | View::Range | View::Limits | View::Record | View::Settings | View::Gen => self.tap_page(clk, x, y),
            View::Dmm => {
                if y < 37 && ui::bar_temp_hit(x) {
                    // The status bar temperature on / off (owner
                    // 2026-11-29): off = no sensor read, no gap in the
                    // readings (unless the temperature correction is on).
                    self.dmm.bar_t = !self.dmm.bar_t;
                } else if ui::value_hit(x, y) {
                    self.resolution_cycle(now);
                } else if ui::rate_chip_hit(x, y) {
                    self.rate_cycle(now);
                } else if self.wave_avail() && ui::wave_chip_hit(x, y) {
                    self.wave_open(clk);
                } else if x < ui::CHART_X && ui::chart_rows().contains(&y) {
                    self.chart_rate = ui::trend_next(self.chart_rate);
                    self.chart_n = 0;
                    self.chart_dirty = true;
                } else if x < ui::CHART_X + ui::CHART_W && ui::chart_rows().contains(&y) {
                    // The plot (a single tap does nothing there): a double
                    // tap switches the bargraph <-> the history row, as
                    // Settings > Display > DMM row (not with the power
                    // meter, which has its own row).
                    if self.chart_tap != 0 && now.saturating_sub(self.chart_tap) <= CHART_DOUBLE_MS {
                        self.chart_tap = 0;
                        if !self.dmm.pw.on {
                            self.dmm_view.bar_on = !self.dmm_view.bar_on;
                            self.redraw = true;
                        }
                    } else {
                        self.chart_tap = now.max(1);
                    }
                } else if let Some(i) = ui::button_hit(x, y) {
                    self.press_func(clk, i);
                }
            }
            View::DmmScope => {
                // Open function band: its buttons (kept open 4 s from the
                // last tap); a tap anywhere else closes it first.
                if self.band_until != 0 {
                    if let Some(i) = ui::func_band_hit(x, y) {
                        self.band_until = now + BAND_MS;
                        self.press_func(clk, i);
                        return;
                    }
                    self.band_close();
                    return;
                }
                // (Strip, panel, badges: scope_page.rs.)
            }
            // The scope page handles its own taps (scope_page.rs).
            View::Scope => {}
            View::GenMod => self.gen_mod_tap(clk, y),
            View::Menu => match ui::main_menu_hit(x, y) {
                Some(0) => self.show(View::Dmm, clk),
                Some(1) => self.show(View::Scope, clk),
                Some(2) => self.show(View::Gen, clk),
                Some(3) => {
                    self.set_tab = 0;
                    self.show(View::Settings, clk)
                }
                Some(5) => self.gallery_open(clk),
                Some(_) => {
                    let c = self.combo;
                    self.show(c, clk);
                }
                None => {}
            },
        }
        let _ = dmm::button_of;
    }
}
