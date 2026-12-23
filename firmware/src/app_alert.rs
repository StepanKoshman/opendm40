//! Alarms, dialogs, toasts, the power-off warning, the screenshot (app.rs
//! `App`).

use super::*;

impl App {
    /// A gesture that silences the danger alarm: 0 no, 1 yes and it goes on
    /// (a side key, a tap on a toast), 2 yes and it ends here (a tap on the
    /// alert badge: the DMM status slot ui::hold_label 119..202 x 1..33,
    /// the combined view's strip badge, scope_ui ST_BADGE 19..81 x 46..63;
    /// a few px around both).
    pub(super) fn alarm_hit(&self, g: &Gesture) -> u8 {
        let p = match *g {
            Gesture::KeyDown(_) => return 1,
            Gesture::Tap(p) => p,
            _ => return 0,
        };
        let (x, y) = (p.x, p.y);
        if matches!(self.overlay, Some(crate::dialog::Overlay::Toast { .. })) && crate::dialog::toast_hit(x, y) {
            return 1;
        }
        let badge = match self.view {
            View::Dmm => (115..206).contains(&x) && y < 37,
            View::DmmScope => (15..85).contains(&x) && (42..67).contains(&y),
            _ => false,
        };
        if badge { 2 } else { 0 }
    }

    /// Close the overlay; the view is redrawn on the next tick.
    pub(super) fn overlay_close(&mut self) {
        self.overlay = None;
        self.redraw = true;
        crate::dialog::toast_gone();
    }

    /// A screenshot gesture (3-finger swipe, the scope's Print screen). A
    /// fast-log session or an upload holds the disk for an unbounded time:
    /// "Disk busy" now, nothing written. The request used to wait in
    /// `shot_req` for `can_draw`, which a fast-log session keeps false, so it
    /// ran after the session (device 2026-10-23, S023) and never got the
    /// Busy answer of screenshot.rs.
    pub(crate) fn shot_request(&mut self, now: u64) {
        if crate::fastlog::holds_disk() || crate::upload::busy() {
            self.shot_toast(now, crate::screenshot::Shot::Busy);
        } else {
            self.shot_req = true;
        }
    }

    /// UF-17: start writing the screen to the disk (screenshot.rs, in slices
    /// from tick(), ~5 s; the screen is frozen until its last row is read):
    /// a chirp now, a toast + beep when done (`shot_toast`). A swipe while one
    /// is in flight is ignored with a low beep.
    pub(super) fn screenshot(&mut self, now: u64) {
        let ok = crate::screenshot::start();
        self.beep(now, if ok { 60 } else { 300 });
    }

    /// UF-28: before the idle power-off, "Auto power-off in 30 s" (20, 10)
    /// with a beep that ignores a 0 % volume. Not an input: the countdown
    /// goes on unless the user touches the screen or a key.
    /// No idle shutdown (nor its countdown): Shutdown Never, or during a
    /// MIN/MAX/AVG recording session (FR-02; started explicitly, see
    /// Stats::rec), while the power meter integrates energy with a current
    /// flowing, during a CSV recording (Record page: a 24 h log on battery;
    /// decisions-2026-10-22.md #1), or while the inrush page is armed or
    /// capturing (its stream runs: #144, a load that starts on its own), or
    /// while the decoder's frame log runs (app_log.rs: a session left to
    /// watch a bus). Dimming still applies. USB power holds it off through `idle` (`tick`,
    /// autooff.rs).
    pub(super) fn off_held(&self) -> bool {
        self.off_ms() == 0
            || self.meter.stats.rec
            || self.dmm.pw.integrating()
            || crate::csvlog::active()
            || crate::inrush::ses().streaming
            || self.scope.log_on()
    }

    pub(super) fn off_warn(&mut self, now: u64, idle: u64) {
        let off = self.off_ms();
        if self.off_held() || idle + OFF_WARN_MS <= off {
            self.off_warned = 0;
            return;
        }
        let k = (idle + OFF_WARN_MS - off) / OFF_WARN_STEP_MS;
        if k < self.off_warned || k >= OFF_WARN_MS / OFF_WARN_STEP_MS {
            return;
        }
        self.off_warned = k + 1;
        // Dimmed: full backlight for the countdown (`dimmed` stays set, so
        // the idle dim does not re-trigger; any input restores as usual).
        if self.dimmed {
            backlight(self.backlight);
        }
        buzzer(true, self.volume.max(ALERT_VOL));
        self.beep_until = now + 200;
        let mut b = [0u8; 32];
        let mut t = [0u8; 16];
        let secs = crate::dmm::format(&mut t, ((OFF_WARN_MS - k * OFF_WARN_STEP_MS) / 1000) as f32, 0);
        let mut n = 0;
        for part in ["Auto power-off in ", secs, " s"] {
            b[n..n + part.len()].copy_from_slice(part.as_bytes());
            n += part.len();
        }
        let txt = core::str::from_utf8(&b[..n]).unwrap_or("");
        if !self.toast_defer(txt, false) {
            self.toast_draw(now, txt, false);
        }
    }

    /// Wrong-connection alert of the latest reading (sentinel.rs): a toast
    /// once per assertion, in any view; LIVE? beeps once 100 ms, V-JACK? is
    /// silent. The badge comes with the reading (DMM status slot,
    /// combined-view strip). The dangerous ones (doc 4.10: A-JACK, A-PROT
    /// while its current flows, a current above the 10 A rating) are the
    /// danger alarm's (`alert_beep`): noted here per reading.
    #[inline(never)] // size
    pub(super) fn alert(&mut self, now: u64, r: &Reading) {
        use crate::sentinel::Alert;
        let a = r.alert;
        // A-PROT: dangerous while the current flows. It trips only in DC V /
        // mV, which keep the probe in the row while latched (doc 4.8): its
        // reading below APROT_GONE_A = the source is gone and the latch only
        // waits for the user (badge, no alarm). In a function without the
        // probe (the latch holds there too) its last value stands: a source
        // removed before the change stays quiet (the user did the right
        // thing: no new alarm), one still there keeps sounding (the cap).
        // A-JACK only where V-COM cannot fake it (sentinel `ajack_alarm`:
        // not in the ohm-network rows; doc 4.10): the badge stays.
        self.danger_rd = (a == Alert::AJack && self.dmm.sent.ajack_alarm()) || (a == Alert::AProt && self.dmm.sent.probe_a >= crate::sentinel::APROT_GONE_A);
        let pw = r.power.map(|p| (p.ik, p.i_ol, p.i));
        if crate::danger::over_rating(r.mode, r.range, r.main.ol, r.si, pw) {
            self.i10_since.get_or_insert(now);
        } else {
            self.i10_since = None;
        }
        let seq = self.dmm.sent.seq;
        if seq != self.alert_seq {
            self.alert_seq = seq;
            if a != Alert::None {
                if !is_page(self.view) || self.view == View::Menu {
                    self.toast(now, crate::dmm::pw::hint_toast(a, self.dmm.pw.on), false);
                }
                match a {
                    Alert::Live => self.beep(now, 100),
                    // OVERLOAD: one 300 ms beep (doc 4.4) at the key / alert
                    // volume also with the key beep off (a safety cue, as
                    // A-JACK's pattern); the toast says why the range changed.
                    Alert::Overload => {
                        buzzer(true, self.volume);
                        self.beep_until = now + 300;
                    }
                    _ => {}
                }
            }
        }
        // The power meter's expired current limit (its own pattern).
        if !(self.dmm.pw.on && self.dmm.pw_state().over == 2) {
            self.alert_beep_t0 = None;
        }
    }

    /// Per pass: the danger alarm (danger.rs, doc 4.10) owns the buzzer
    /// while it sounds (Loud: 100 % whatever the volume; Volume: the key /
    /// alert volume). Only with the DMM running: no readings, no claim (the
    /// scope / generator views switch its rail off). Otherwise the power
    /// meter's current-limit pattern: 3 x 50 ms (50 ms apart) every 2 s at
    /// the key / alert volume (0 % = silent); never over another beep in
    /// progress.
    pub(super) fn alert_beep(&mut self, now: u64) {
        let i10 = self.i10_since.is_some_and(|t| now.saturating_sub(t) >= crate::danger::I10_ASSERT_MS);
        let active = (self.danger_rd || i10) && self.scope.dmm_rail();
        match self.alarm.feed(now, active, self.alarm_mode != crate::danger::OFF) {
            crate::danger::Out::Tone(t) => {
                buzzer_tone(t, if self.alarm_mode == crate::danger::LOUD { 100 } else { self.volume });
                self.alert_buzz = false;
                return;
            }
            crate::danger::Out::Stop => {
                buzzer_tone(0, 0);
                self.beep_until = 0;
                self.alert_buzz = false;
            }
            crate::danger::Out::Idle => {}
        }
        let on = match self.alert_beep_t0 {
            Some(t0) => {
                let ph = now.saturating_sub(t0) % 2000;
                ph < 250 && (ph / 50) % 2 == 0
            }
            None => false,
        };
        if on != self.alert_buzz && self.beep_until == 0 {
            self.alert_buzz = on;
            buzzer(on, self.volume);
        }
    }

    /// Fuse-check dialog (doc 4.3 / 4.7) at `stage` (0 instructions, 1
    /// measuring, 2 the verdict of `Dmm::fuse_state`).
    pub(super) fn fuse_dialog(&mut self, now: u64, stage: u8) {
        use crate::dialog as d;
        let until = now + if stage == 1 { 20_000 } else { 60_000 };
        self.overlay = Some(d::Overlay::FuseCheck { until, stage });
        self.redraw = true;
        self.last_input = now;
        let mut b = [0u8; 32];
        ui::fuse_screen(stage, self.dmm.fuse_state(), &mut b);
    }

    /// Per tick: a fuse check that ended (dialog or SYST:FUSE:TEST) -> the
    /// meter restarts on the function it went back to; the dialog shows
    /// the verdict with a beep (100 ms OK, 300 ms otherwise).
    pub(super) fn fuse_tick(&mut self, _clk: &mut Clock, now: u64) {
        let busy = self.dmm.fuse_state() == crate::sentinel::FuseRes::Busy;
        if self.fuse_busy && !busy {
            self.func_changed();
            let aborted = self.dmm.fuse_state() == crate::sentinel::FuseRes::Idle;
            if aborted && matches!(self.overlay, Some(crate::dialog::Overlay::FuseCheck { .. })) {
                // Ended by another choice (a SCPI CONF:, the BT mode byte).
                self.overlay_close();
            } else if let Some(crate::dialog::Overlay::FuseCheck { stage: 1, .. }) = self.overlay {
                let ok = matches!(self.dmm.fuse_state(), crate::sentinel::FuseRes::Ok(_));
                buzzer(true, self.volume);
                self.beep_until = now + if ok { 100 } else { 300 };
                self.fuse_dialog(now, 2);
            }
        }
        self.fuse_busy = busy;
    }

    /// A toast over the view (dialog.rs); the view is redrawn when it goes.
    /// Dropped while a screenshot reads the panel (it would land in the rows
    /// not read yet; screenshot.rs "Frozen image"); the caller's beep stays.
    /// A confirm / dialog up (`Overlay::modal`): the toast waits for its end
    /// (`toast_defer`) instead of replacing it. A toast used to take the
    /// overlay slot: the confirm vanished without its No path (the energy
    /// reset's Yes then hit the bare page: powtest ereset-hint; a fuse check
    /// kept measuring, a firmware question stayed unanswered).
    pub(super) fn toast(&mut self, now: u64, txt: &str, ok: bool) {
        self.last_input = now;
        if crate::screenshot::frozen() || self.toast_defer(txt, ok) {
            return;
        }
        self.toast_draw(now, txt, ok);
    }

    /// Keep `txt` for after the confirm that is up (or the scope popup's
    /// repaint, `toast_hold`); false = none is up.
    pub(super) fn toast_defer(&mut self, txt: &str, ok: bool) -> bool {
        if !self.toast_hold && !self.overlay.is_some_and(|o| o.modal()) {
            return false;
        }
        let mut n = txt.len().min(TOAST_LATER_MAX);
        while !txt.is_char_boundary(n) {
            n -= 1;
        }
        self.toast_later[..n].copy_from_slice(&txt.as_bytes()[..n]);
        self.toast_later_n = n as u8;
        self.toast_later_ok = ok;
        true
    }

    /// The deferred toast, once the confirm has gone and the page under it
    /// is drawn again (`tick`). Not an input: the idle timers go on.
    #[inline(never)]
    pub(super) fn toast_later_show(&mut self, now: u64) {
        let (b, n) = (self.toast_later, self.toast_later_n as usize);
        self.toast_later_n = 0;
        if crate::screenshot::frozen() {
            return;
        }
        self.toast_draw(now, core::str::from_utf8(&b[..n]).unwrap_or(""), self.toast_later_ok);
    }

    pub(super) fn toast_draw(&mut self, now: u64, txt: &str, ok: bool) {
        self.sp_end_hold(now);
        self.overlay = Some(crate::dialog::Overlay::Toast { until: now + crate::dialog::TOAST_MS });
        self.redraw = true;
        crate::dialog::toast(txt, ok);
    }
}
