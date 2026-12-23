//! The scope engine: the wave view and the log to the disk, one long stream
//! each (methods of `Scope`, scope.rs).

use super::*;

impl Scope {
    /// Source DMM on (the MCX acquisition stops; its settings are kept for
    /// `wave_exit`); the wave view's own settings come back.
    #[inline(never)] // .cold (link-native.x): entering the wave view
    pub fn wave_enter(&mut self, sc: WaveScale, now: u64) {
        if self.wave {
            self.wave_scale(sc);
            return;
        }
        self.halt();
        self.levels_reset(); // the wave view's own rows, at its scale
        let ws = wv().s;
        *wv() = Wave::NEW;
        wv().s = ws;
        wv().mcx = self.s;
        self.stored_valid = false;
        self.wave = true;
        self.dpo_claim(false);
        SHORT_RING.store(0, core::sync::atomic::Ordering::Relaxed);
        wv().sc = sc;
        wv().fs = 0; // apply: restart at the timebase's rate
        let mut s = ws;
        s.run = true;
        s.range = wv().mcx.range;
        self.apply(s, now);
    }

    /// Back to the MCX source with its settings (the stored wave record is
    /// dropped: BUF belongs to the MCX acquisition again).
    #[inline(never)] // .cold (link-native.x): leaving the wave view
    pub fn wave_exit(&mut self, now: u64) {
        if !self.wave {
            return;
        }
        self.halt();
        wv().s = self.s;
        self.wave = false;
        self.levels_reset(); // the MCX rows, at the MCX scale
        self.stored_valid = false;
        self.hold = false;
        let m = wv().mcx;
        self.apply(m, now);
    }

    pub fn wave_on(&self) -> bool {
        self.wave
    }

    /// The acquisition may skip polls (its record waits in BUF or the
    /// hardware stops it): a linear record or the comparator's raw ring
    /// (fs above PK_FS, not the software stream, not roll / wave view).
    /// The page holds new frames back while the last one is still being
    /// painted (App::scope_poll), so a screen never shows two records.
    pub fn may_wait(&self) -> bool {
        self.s.run && !self.wave && !self.rolling() && !self.stream && !rg().pk
    }

    /// Start (or restart at another rate) the decoder's frame log stream
    /// (app_log.rs): BUF is lent (the stored record is gone), the DMA
    /// fills its first LOG_RING samples circularly at the table rate at or
    /// above `fs` (at most LOG_FS_MAX). The front end stays as the scope
    /// set it. Returns the rate.
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    #[inline(never)] // .cold (link-native.x): the decoder's log starts
    pub fn log_begin(&mut self, fs: u32, now: u64) -> u32 {
        if !self.log {
            self.lend_buf();
            self.log = true;
            // The log's memory is BUF to its end (`log_mem`).
            self.dpo_claim(false);
            SHORT_RING.store(0, core::sync::atomic::Ordering::Relaxed);
        } else {
            self.halt();
        }
        let fs = fs.min(LOG_FS_MAX);
        self.log_fs = HW.iter().rev().find(|h| h.0 >= fs).map_or(LOG_FS_MAX, |h| h.0);
        self.log_run(now);
        self.log_fs
    }

    /// The log's DMA (again: after a halt, a settings change).
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub(super) fn log_run(&mut self, now: u64) {
        let (_, psc, arr, ccr4) = *HW.iter().find(|h| h.0 == self.log_fs).unwrap_or(&HW[0]);
        unsafe {
            w32(LIFCR, 0x3D << 22);
            w32(HIFCR, 0x3D);
            w32(TIM8, 0);
            w32(TIM8 + 0x28, 0);
            w32(TIM8 + 0x2C, 3);
            w32(TIM8 + 0x34, 2);
            w32(TIM8 + 0x38, 0);
            w32(TIM8 + 0x18, 6 << 4);
            w32(TIM8 + 0x20, 1);
            w32(TIM8 + 0x44, 1 << 15);
            w32(TIM1, 0);
            w32(TIM1 + 0x28, psc);
            w32(TIM1 + 0x2C, arr);
            w32(TIM1 + 0x40, ccr4);
            w32(TIM1 + 0x1C, 6 << 12);
            w32(TIM1 + 0x20, 1 << 12);
            w32(TIM1 + 0x44, 1 << 15);
            w32(TIM1 + 0x0C, 1 << 12);
            w32(TIM1 + 0x14, 1);
            w32(TIM8 + 0x0C, 1 << 10);
            w32(S3 + 0x08, GPIOB_IDR);
            w32(S3 + 0x0C, core::ptr::addr_of!(LATCH) as u32);
            w32(S3 + 0x04, 2);
            w32(S3, (7 << 25) | (3 << 16) | (1 << 13) | (1 << 11) | (1 << 8) | 1);
            w32(S4 + 0x08, core::ptr::addr_of!(LATCH) as u32);
            w32(S4 + 0x0C, core::ptr::addr_of!(DMA.buf) as u32);
            w32(S4 + 0x04, LOG_RING as u32);
            w32(S4, (6 << 25) | (3 << 16) | (1 << 13) | (1 << 11) | (1 << 10) | (1 << 8) | 1);
            w32(TIM8, 1);
            w32(TIM1, 1);
        }
        self.log_live = true;
        LOG_LIVE.store(true, core::sync::atomic::Ordering::Relaxed);
        self.log_gen = self.log_gen.wrapping_add(1);
        self.log_wr = 0;
        self.log_last = 0;
        self.log_ms = now;
        self.log_cyc = unsafe { r32(0xE000_1004) };
    }

    /// Pause the log stream (the log's memory stays); `log_resume` goes on.
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_halt(&mut self) {
        if self.log_live {
            self.halt();
            self.log_live = false;
            LOG_LIVE.store(false, core::sync::atomic::Ordering::Relaxed);
        }
    }

    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_resume(&mut self, now: u64) {
        if self.log && !self.log_live {
            self.log_run(now);
        }
    }

    /// End the log: BUF back to the scope (the next poll starts an
    /// acquisition; no stored record, `rec_gen` moves on so nothing kept
    /// for the old one shows).
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_end(&mut self) {
        if !self.log {
            return;
        }
        self.halt();
        self.log = false;
        self.log_live = false;
        LOG_LIVE.store(false, core::sync::atomic::Ordering::Relaxed);
        self.stored_valid = false;
        self.rec_gen = self.rec_gen.wrapping_add(1);
        crate::cring::reset(false);
        self.return_buf();
    }

    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_on(&self) -> bool {
        self.log
    }

    /// The log stream: (samples written since its start, its generation,
    /// whole ring laps missed), None while paused. A new generation starts
    /// at sample 0.
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_poll(&mut self, now: u64) -> Option<(u64, u32, u32)> {
        if !self.log_live {
            return None;
        }
        if !self.powered || now < self.relay_until {
            // The rail / relays settle (the log started from another
            // view, a V/div change): the stream starts again after.
            self.log_settle = true;
            return None;
        }
        if self.log_settle {
            self.log_settle = false;
            self.log_run(now);
            return None;
        }
        let cyc = unsafe { r32(0xE000_1004) };
        let r = LOG_RING;
        let wr = (r - unsafe { r32(S4 + 0x04) } as usize % (r + 1)) % r;
        let d = ((wr + r - self.log_last) % r) as u64;
        // The ring position shows the advance modulo the ring: whole laps
        // from the time since the last poll, on the cycle counter (it wraps
        // after 21 s; beyond 10 s the ms clock).
        let exp = if now.saturating_sub(self.log_ms) < 10_000 {
            cyc.wrapping_sub(self.log_cyc) as u64 * self.log_fs as u64 / crate::clock::HCLK_HZ as u64
        } else {
            now.saturating_sub(self.log_ms) * self.log_fs as u64 / 1000
        };
        let laps = if exp > d + r as u64 / 2 { (exp - d + r as u64 / 2) / r as u64 } else { 0 };
        self.log_wr += d + laps * r as u64;
        self.log_last = wr;
        self.log_ms = now;
        self.log_cyc = cyc;
        Some((self.log_wr, self.log_gen, laps as u32))
    }

    /// The log's sample ring (sample n at n % LOG_RING) and its rate.
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_ring(&self) -> (&'static [u16], u32) {
        // SAFETY: main loop only; the DMA writes the ring, readers take
        // samples well behind its position (app_log.rs).
        (unsafe { &(&*core::ptr::addr_of!(DMA.buf))[..LOG_RING] }, self.log_fs)
    }

    /// The log's memory: BUF above the ring (bytes).
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    pub fn log_mem(&self) -> (*mut u8, usize) {
        (unsafe { (core::ptr::addr_of_mut!(DMA.buf) as *mut u8).add(LOG_RING * 2) }, (CAP - LOG_RING) * 2)
    }

    /// Lend BUF to the inrush capture (src/app_inrush.rs): the MCX
    /// acquisition stops (its DMA writes BUF) and stays idle, the stored
    /// record is dropped, until `return_buf`. Not with the wave view on.
    pub fn lend_buf(&mut self) {
        self.halt();
        self.stored_valid = false;
        self.lent = true;
        // A decode of the record in flight is gone with it.
        self.hold_restart = false;
    }

    /// BUF while lent (the inrush ring / trace), else None.
    #[inline(always)]
    pub fn lent_buf(&self) -> Option<&'static mut [u16]> {
        // SAFETY: main loop only; while lent nothing else in scope.rs
        // touches BUF (poll_frame returns at once, no DMA runs).
        self.lent.then(|| unsafe { &mut (&mut *core::ptr::addr_of_mut!(DMA.buf))[..INRUSH_LEN] })
    }

    /// BUF back to the scope: the next poll starts an acquisition.
    #[inline(never)] // size
    pub fn return_buf(&mut self) {
        if self.lent {
            self.lent = false;
            self.busy = false;
            self.hold_restart = false;
        }
    }

    /// The settings to persist: the MCX ones while the wave view runs.
    #[inline(never)] // size
    pub fn mcx_settings(&self) -> Settings {
        if self.wave { wv().mcx } else { self.s }
    }

    pub fn wave_scale_now(&self) -> WaveScale {
        wv().sc
    }

    /// New DMM range / function scale: the record restarts (the app
    /// restarts the stream on the new row, then `wave_live`).
    pub fn wave_scale(&mut self, sc: WaveScale) {
        wv().sc = sc;
        self.levels_follow(); // the levels keep their SI value
        self.s.ac = sc.ac;
        wv().live = false;
        self.busy = false;
        // Stopped: the stored record stays (its own scale, `stored_ab`),
        // drawn at the new V/div.
        if self.s.run {
            self.stored_valid = false;
        }
    }

    /// A screen-only V/div step (`wave_steps`, the same DMM row): the codes
    /// keep their scale; the acquisition in flight restarts (`apply`: the
    /// trigger levels keep their SI value, their rows and codes follow), a
    /// stopped record is drawn again at the new V/div.
    pub fn wave_vdiv_set(&mut self, vdiv: f32, now: u64) {
        wv().sc.vdiv = vdiv;
        let s = self.s;
        self.apply(s, now);
        self.refresh();
    }

    /// The stream has to be (re)started at this rate (once).
    pub fn take_wave_restart(&mut self) -> Option<u32> {
        if self.wave && wv().restart {
            wv().restart = false;
            return Some(wv().fs);
        }
        None
    }

    /// Rate the wave view wants (0 = none).
    pub fn wave_fs(&self) -> u32 {
        if self.wave { wv().fs } else { 0 }
    }

    /// The stream was (re)started at `wave_fs` with a fresh ring (index 0).
    pub fn wave_live(&mut self) {
        let w = wv();
        // A new ring: every index (record, trigger) starts again at 0.
        (w.tot, w.slot0, w.first, w.dropped, w.seen, w.next_min) = (0, 0, 0, 0, 0, 0);
        let long = self.long_rec();
        crate::cring::reset(wv().fs <= PK_FS && long);
        (w.pend, w.ready, w.gen) = (None, None, 0);
        w.stale = false;
        w.live = true;
        w.shown = None;
        self.busy = false;
        if self.s.run {
            self.stored_valid = false;
        }
    }

    /// The stream is not running (stopped behind the view's back).
    pub fn wave_dead(&mut self) {
        wv().live = false;
        self.busy = false;
    }

    /// Arm a wave acquisition: the record resynchronised when stale (the
    /// backlog thrown away), roll set up, the ISR trigger configured.
    pub(super) fn wave_start(&mut self, now: u64, src: &mut dyn WaveSource) {
        self.gsync = None; // the DMM's clock: no generator phase

        if wv().stale {
            let n = src.drain(&mut |_| {});
            let w = wv();
            w.tot += n as u64;
            w.slot0 = w.tot;
            w.first = w.tot;
            crate::cring::reset(w.fs <= PK_FS && self.long_rec());
            w.dropped = src.dropped();
            w.stale = false;
            w.shown = None;
            self.stored_valid = false;
        }
        // The wave record is the packed ring, written by wave_drain.
        (rg().pk, rg().raw) = (true, false);
        self.rolling = self.roll_ok();
        let (pre, _) = self.hw_split();
        let w = wv();
        w.pend = None;
        w.ready = None;
        w.next_min = w.next_min.max(w.first + pre as u64);
        if self.rolling {
            // Samples per column from the timebase, not `screen`: that is
            // clamped to the record (CAP), so from 5 s/div (1200 S/s) every
            // slower timebase rolled at the 2 s/div speed (device d8e249d:
            // ~20 px/s at 2, 20 and 50 s/div). Roll keeps no record.
            let full = 25_000u64 * w.fs as u64 / TB[self.s.tb].0.max(1) as u64;
            w.per = (full / COLS as u64).clamp(1, u32::MAX as u64) as u32;
            w.racc = (u16::MAX, 0);
            w.rn = 0;
            unsafe { (*core::ptr::addr_of_mut!(ROLL_COLS)).fill((u16::MAX, u16::MAX)) };
            self.roll_next = now;
            src.trigger_off();
            w.gen = 0;
        } else {
            let st = self.s;
            let (wlo, whi) = crate::trigsoft::pulse_window(st.pcond, st.pwidth * w.fs as f32);
            let c = crate::trigsoft::StreamCfg {
                ttype: st.ttype,
                rising: st.rising,
                l: self.trig_code(),
                l2: self.runt_code(),
                wlo,
                whi,
            };
            // Single: the first event after the pre-trigger history; the
            // others pick from the event list (`wave_frame`).
            let min = if st.mode == TrigMode::Single { wv().first + pre as u64 } else { 0 };
            wv().gen = src.set_trigger(&c, min as u32);
            wv().seen = src.event_count();
        }
        self.deadline = now + self.auto_timeout();
        self.busy = true;
    }

    /// The wave view between the scope pass's slow parts (app.rs
    /// `sp_paint_pass`: before the paint and before a measurement cell):
    /// the ring into BUF so it never holds more than one part's time. The
    /// ring holds 2048 samples, 26.7 ms at 76 800 S/s, and a pass with a
    /// status change (status badge ~6 ms + record bar ~7.6 ms) plus a cell
    /// (~10 ms) after the acquisition (~6 ms) took ~30 ms (emulator --mips
    /// 110, a 10 Hz square at 1 ms/div): the ring overflowed, `dropped` grew
    /// (device c785807 M3: ~50/s) and every overflow restarted the record.
    pub fn wave_keep(&mut self, src: &mut dyn WaveSource) {
        if self.wave && wv().live && self.busy {
            self.wave_drain(src);
        }
    }

    /// Ring -> BUF (packed, and the roll columns).
    pub(super) fn wave_drain(&mut self, src: &mut dyn WaveSource) {
        let cols = unsafe { &mut *core::ptr::addr_of_mut!(ROLL_COLS) };
        let w = wv();
        let mut tot = w.tot;
        let roll = self.rolling;
        let (per, mut acc, mut rn) = (w.per, w.racc, w.rn);
        src.drain(&mut |raw| {
            let c = crate::trigsoft::ad2_code10(raw) as u16;
            crate::cring::push(c);
            tot += 1;
            if roll {
                acc = (acc.0.min(c), acc.1.max(c));
                rn += 1;
                if rn >= per {
                    cols.copy_within(1.., 0);
                    cols[COLS - 1] = acc;
                    acc = (u16::MAX, 0);
                    rn = 0;
                }
            }
        });
        (w.tot, w.racc, w.rn) = (tot, acc, rn);
    }

    /// Oldest index in BUF.
    pub(super) fn wave_oldest(&self) -> u64 {
        wv().first.max(wv().slot0 + crate::cring::first() as u64)
    }

    /// The record oldest -> newest: (its first slot, length, the stream
    /// index of its first sample).
    pub(super) fn wave_linear(&self) -> (usize, usize, u64) {
        let oldest = self.wave_oldest();
        (oldest.wrapping_sub(wv().slot0) as u32 as usize, (wv().tot - oldest) as usize, oldest)
    }

    /// Show the screen around trigger index `t` (None: the newest screen,
    /// untriggered) as the stored record's window.
    pub(super) fn wave_emit(&mut self, now: u64, t: Option<u64>) -> Option<Frame<'static>> {
        let (off, len, base) = self.wave_linear();
        let (pre, _) = self.hw_split();
        if len < self.screen {
            return None;
        }
        let start = match t {
            Some(t) => (t - pre as u64 - base) as usize,
            None => len - self.screen,
        };
        let trig = t.map(|_| start + pre);
        self.snapshot_mark(off, len, start + self.screen / 2, trig, false, 0);
        wv().shown = Some((base + (start + self.screen / 2) as u64, t));
        wv().last_emit = now;
        self.deadline = now + self.auto_timeout();
        if let Some(t) = t {
            wv().next_min = t + 1;
            if self.s.mode == TrigMode::Single {
                self.s.run = false;
                self.busy = false;
                wv().stale = true;
            }
        }
        self.frame(start, trig)
    }

    #[inline(never)] // size
    pub(super) fn wave_frame(&mut self, now: u64, src: &mut dyn WaveSource) -> Option<Frame<'static>> {
        if !wv().live {
            // Waiting for the (re)start: whatever the old stream left.
            src.drain(&mut |_| {});
            return None;
        }
        if !self.busy {
            self.wave_start(now, src);
        }
        self.wave_drain(src);
        let holes = src.dropped();
        if holes != wv().dropped {
            // A hole: the ring overflowed (a main-loop stall > 213 ms at
            // 9600 S/s) or the ISR missed conversions. No triggered frame
            // spans it: the record starts again at the newest sample (and
            // the trigger re-arms); roll just goes on (a short gap in the
            // trace, as the timestamps say).
            wv().dropped = holes;
            if !self.rolling {
                let w = wv();
                w.first = w.tot;
                (w.pend, w.ready, w.shown) = (None, None, None);
                self.busy = false;
                return None;
            }
        }
        if self.rolling {
            if now < self.roll_next {
                return None;
            }
            self.roll_next = now + 100;
            return self.cols_frame(wave_real_fs(wv().fs));
        }
        let (pre, post) = self.hw_split();
        let (tot, oldest) = (wv().tot, self.wave_oldest());
        let tail = tot as u32;
        // ISR index (u32, the ring's) -> record index; an event of a sample
        // pushed after the drain is ahead of `tot`.
        let abs = |i: u32| (tot as i64 - tail.wrapping_sub(i) as i32 as i64).max(0) as u64;
        let ok = |t: u64, nm: u64| t >= nm && t >= oldest + pre as u64;
        if self.s.mode == TrigMode::Single {
            if let Some(t) = src.first(wv().gen).map(abs) {
                if t + post as u64 <= tot {
                    if ok(t, 0) {
                        return self.wave_emit(now, Some(t));
                    }
                    // Its pre-trigger part is gone (cannot happen: the
                    // minimum is first + pre): arm again.
                    self.busy = false;
                }
            }
            return None;
        }
        // Normal / Auto: the newest event whose post-trigger part is in;
        // else wait for the earliest incomplete one.
        let w = wv();
        let nm = w.next_min;
        if let Some(p) = w.pend {
            if p + post as u64 <= tot {
                w.ready = Some(p);
                w.pend = None;
            }
        }
        let (mut ready, mut pend) = (w.ready, w.pend);
        let mut seen = w.seen;
        src.events(&mut seen, &mut |i| {
            let t = abs(i);
            if !ok(t, nm) {
                return;
            }
            if t + post as u64 <= tot {
                ready = Some(t);
                pend = None;
            } else if pend.is_none() {
                pend = Some(t);
            }
        });
        let w = wv();
        (w.ready, w.pend, w.seen) = (ready, pend, seen);
        if let Some(t) = ready {
            if now >= w.last_emit + WAVE_FRAME_MS && ok(t, 0) {
                w.ready = None;
                return self.wave_emit(now, Some(t));
            }
            return None;
        }
        if self.s.mode == TrigMode::Auto && now >= self.deadline && tot - oldest >= self.screen as u64 {
            return self.wave_emit(now, None);
        }
        None
    }

    /// STOP in the wave view: the record linearised and kept, anchored on
    /// the frame on screen (roll: the newest sample at the right edge).
    pub(super) fn wave_freeze(&mut self) -> bool {
        let (was_busy, was_rolling) = (self.busy, self.rolling);
        self.busy = false;
        self.rolling = false;
        wv().stale = true;
        if !was_busy || !wv().live {
            return true;
        }
        let (off, len, base) = self.wave_linear();
        if was_rolling {
            self.snapshot_mark(off, len, len.saturating_sub(1), None, true, 0);
            return true;
        }
        match wv().shown {
            Some((c, t)) if c >= base && c < base + len as u64 => {
                let trig = t.filter(|&t| t >= base && t < base + len as u64).map(|t| (t - base) as usize);
                self.snapshot_mark(off, len, (c - base) as usize, trig, false, 0);
            }
            _ => self.snapshot_mark(off, len, len.saturating_sub(self.screen / 2), None, false, 0),
        }
        true
    }
}
