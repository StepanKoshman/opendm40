//! The scope engine: the streamed record of the slow timebases, roll and the
//! generator / CH2 as the source (methods of `Scope`, scope.rs).

use super::*;

impl Scope {
    /// A stream record without the generator's phase (the reading at its
    /// start failed, or the generator was restarted since: a new epoch):
    /// read it now against the record's sample 0 (`t_s0`, the DWT of the
    /// TIM1 start + CC4), so a long Normal wait does not stay blind. `wr`
    /// (samples written) unwraps the 21 s DWT wrap. The samples before a
    /// generator restart get the new phase too (only later ones are
    /// searched; the GEN trace of that record is off by the restart).
    #[inline(never)] // size
    pub(super) fn gen_resync(&mut self, wr: u64) {
        let Some(s0) = self.t_s0 else { return };
        let Some((t, shape)) = crate::gen::running() else { return };
        let ep = crate::gen::epoch();
        let Some((g, d)) = crate::gen::now() else { return };
        let (q, k) = crate::gen::loop_ticks(&t);
        let s = self.t_step as f64;
        let span = 4_294_967_296.0;
        let e0 = d.wrapping_sub(s0) as f64;
        let e = e0 + span * round_f64((wr as f64 * s - e0) / span);
        let t0 = g as f64 - e - gen_lag() as f64;
        let sy = crate::gen::Sync { t0: crate::gen::wrap(t0, q as f64), s, q: q as f64, k: k as f64, shape };
        self.gsync = Some((sy, ep));
    }

    /// The trigger source is the generator (MCX records only).
    pub(super) fn gen_src(&self) -> bool {
        self.s.tsrc == TSRC_GEN && !self.wave
    }

    /// The trigger source is the DMM channel (MCX records with CH2 shown).
    #[inline(never)] // size
    pub(super) fn ch2_src(&self) -> bool {
        self.s.tsrc == TSRC_CH2 && !self.wave && self.ch2_on
    }

    /// The trigger level on CH2's scale (SI): the trigger row read at the
    /// CH2 V/div and position (the right-edge T marker against the CH2
    /// trace).
    pub fn ch2_level(&self) -> f32 {
        let vd = crate::scope_ch2::store().scale().vdiv;
        (140 + self.ch2_pos as i32 - self.s.trig_row) as f32 * 4.0 * vd / 141.0
    }

    /// CH2 trigger: the first sample index (absolute, of the acquisition in
    /// flight) in [n0, n1) at CH2's crossing of `ch2_level`, and the index
    /// up to which CH2's samples have been searched (its store lags the
    /// acquisition by the stream's latency).
    #[inline(never)] // one copy for finish and stream_poll
    pub(super) fn ch2_next(&self, n0: u64, n1: u64) -> (Option<u64>, u64) {
        // Nothing to search yet (the stream's scan floor, the pre-trigger
        // part, is ahead of the samples taken just after a start).
        let Some(s0) = self.t_s0.filter(|_| n0 < n1) else { return (None, n0) };
        // Integer maths (no soft-float f64 in region B): the sample period
        // is a whole number of DWT cycles ((PSC+1)(ARR+1)), sample times
        // wrap with the 32-bit counter.
        let s = (self.t_step as u32).max(1);
        let t = |n: u64| s0.wrapping_add((n as u32).wrapping_mul(s));
        let (t0, t1) = (t(n0), t(n1));
        let (hit, upto) = crate::scope_ch2::store().crossing(t0, t1, self.ch2_level(), self.s.rising);
        let idx = |d: u32| n0 + ((d.wrapping_sub(t0) as i32).max(0) as u32 / s) as u64;
        // (min / max, not `clamp`: its min > max panic is a HardFault here.)
        (hit.map(idx).filter(|&n| n < n1), idx(upto).min(n1))
    }

    /// The generator against the record in flight, when still valid.
    pub(super) fn gen_live(&self) -> Option<crate::gen::Sync> {
        self.gsync.filter(|g| g.1 == crate::gen::epoch()).map(|g| g.0)
    }

    /// GEN trigger: the first sample index (absolute, of the acquisition
    /// in flight) >= `n0` at the generator's crossing of the trigger level
    /// in the edge's direction. None: no phase, or the level is outside the
    /// generator's swing.
    pub(super) fn gen_next(&self, n0: u64) -> Option<u64> {
        let g = self.gen_live()?;
        let ph = g.shape.crossing(self.trig_volts(), self.s.rising)?;
        Some(g.next(n0, ph))
    }

    /// The generator against the stored record (BUF[0] = sample 0), for
    /// the GEN trace; None without one.
    pub fn gen_sync(&self) -> Option<crate::gen::Sync> {
        if self.stored_valid { self.stored_gen } else { None }
    }

    /// GEN trigger, linear record (fs > STREAM_FS): its trigger window
    /// (CAP - screen samples) can be shorter than a generator period, so
    /// the record starts at the generator's phase that puts a crossing in
    /// the window's middle: true = start now (after at most `GEN_SPIN` of
    /// busy-wait), false = not this pass. Auto past its timeout, no
    /// generator, a level outside its swing: start at once (untriggered).
    pub(super) fn gen_ready(&mut self, now: u64) -> bool {
        let fs = tbr(self.s.tb).0;
        if !self.gen_src() || fs <= STREAM_FS || self.roll_ok() {
            return true;
        }
        if self.deadline == 0 {
            self.deadline = now + self.auto_timeout();
        }
        if self.s.mode == TrigMode::Auto && now >= self.deadline {
            return true;
        }
        let Some((t, shape)) = crate::gen::running() else { return true };
        let Some(ph) = shape.crossing(self.trig_volts(), self.s.rising) else { return true };
        let (q, k) = crate::gen::loop_ticks(&t);
        let period = q as f64 / k as f64;
        let (_, psc, arr, ccr4) = *HW.iter().find(|h| h.0 == fs).unwrap_or(&HW[0]);
        let ps = psc as f64 + 1.0;
        let s = ps * (arr as f64 + 1.0);
        let (pre, _) = self.hw_split();
        let win = (self.rec - self.screen) as f64;
        if period <= 0.8 * win * s {
            return true;
        }
        let Some((g, d)) = crate::gen::now() else { return false };
        let x = (g as f64 - gen_lag() as f64) * k as f64 / q as f64;
        let to_next = crate::gen::wrap(ph as f64 - x, 1.0) * period;
        let lead = (pre as f64 + win / 2.0) * s + ccr4 as f64 * ps;
        let wait = crate::gen::wrap(to_next - lead, period);
        if wait > GEN_SPIN as f64 {
            return false;
        }
        let wait = wait as u32;
        while unsafe { r32(DWT_CYCCNT) }.wrapping_sub(d) < wait {}
        true
    }

    /// Absolute number of samples written since start() into the circular
    /// record (as roll_poll: the ring position advanced since the last call).
    /// None: the packed staging ring overran (pk_drain).
    pub(super) fn stream_wr(&mut self, now: u64) -> Option<u64> {
        if rg().pk {
            return self.pk_drain(now).then_some(self.roll_written);
        }
        if rg().fast {
            let n = self.fast_n()?;
            self.roll_written = n;
            self.roll_last_wr = (n % self.cap() as u64) as usize;
            return Some(n);
        }
        let wr = self.raw_wr();
        let d = (wr + capn() - self.roll_last_wr) % capn();
        self.roll_written += d as u64;
        self.roll_last_wr = wr;
        Some(self.roll_written)
    }

    /// Continuous software trigger (fs <= STREAM_FS; the stock's comparator
    /// waits for the edge, this scans every sample as it arrives): the
    /// find_trigger rule with its hysteresis state carried across polls, over
    /// the samples whose pre-trigger part is still in the ring; once a
    /// crossing is found, wait (spin at most STREAM_SPIN_US) until the
    /// post-trigger part is written, stop, linearise. Auto: the newest
    /// screen, untriggered, after the timeout.
    pub(super) fn stream_poll(&mut self, now: u64) -> Option<Frame<'static>> {
        let fs = self.sample_rate() as u64;
        // A gap between two polls longer than the ring: the modulo count in
        // stream_wr cannot see it, and the samples are gone anyway. Restart
        // the search at the write position.
        let cap = self.cap();
        let lost = now.saturating_sub(self.st_poll) * fs / 1000 + 64 >= cap as u64;
        self.st_poll = now;
        let Some(wr) = self.stream_wr(now) else {
            self.halt();
            return None;
        };
        if lost {
            self.st_found = None;
            self.st_armed = false;
            self.st_scan = wr;
            self.st_idx = (wr % cap as u64) as usize;
        }
        let (pre, _) = self.hw_split();
        // Oldest crossing whose pre-trigger part survives until the stop
        // (64 samples of margin for the stop itself).
        let floor = (wr + pre as u64 + 64).saturating_sub(cap as u64).max(self.rec_split().0 as u64);
        // A crossing found while its post part was still to come, and the
        // pass since took longer than the ring's slack (cap - screen: 17 ms
        // at 10 ms/div with the phosphor's memory lent): its pre part is
        // gone. Search on in the running ring instead of restarting the
        // record, which needed the whole pre part again and lost the next
        // one the same way until Auto showed an untriggered screen (owner
        // 2026-11-28: CH1 + the DMM channel lost the sync).
        if self.st_found.is_some_and(|t| t < floor) {
            self.st_found = None;
        }
        if self.st_found.is_none() {
            if self.st_scan < floor {
                self.st_scan = floor;
                self.st_idx = (floor % cap as u64) as usize;
                self.st_armed = false;
            }
            if self.gen_src() {
                // Computed, not searched: the next crossing at or after the
                // scan position, once it has been sampled.
                // (The scan below then starts at `wr`: nothing to scan.)
                if self.gen_live().is_none() {
                    self.gen_resync(wr);
                }
                if let Some(t) = self.gen_next(self.st_scan).filter(|&t| t < wr) {
                    self.st_found = Some(t);
                }
            }
            if self.ch2_src() {
                // CH2's samples up to its store's newest one; the rest at
                // the next poll (no CH1 scan).
                let (hit, upto) = self.ch2_next(self.st_scan, wr);
                self.st_found = hit;
                self.st_scan = hit.unwrap_or(upto).max(self.st_scan);
                self.st_idx = (self.st_scan % cap as u64) as usize;
            }
            let l = self.trig_code();
            let rising = self.s.rising;
            let (mut i, mut armed, mut n) = (self.st_idx, self.st_armed, if self.gen_src() || self.ch2_src() { wr } else { self.st_scan });
            let keep = self.ch2_src();
            while n < wr {
                let v = ring_at(i, n) as i32;
                let hit = if rising {
                    if v < l - 2 {
                        armed = true;
                        false
                    } else {
                        armed && v > l
                    }
                } else if v > l + 2 {
                    armed = true;
                    false
                } else {
                    armed && v < l
                };
                if hit {
                    self.st_found = Some(n);
                }
                n += 1;
                i += 1;
                if i == cap {
                    i = 0;
                }
                if hit {
                    break;
                }
            }
            if !keep {
                (self.st_idx, self.st_armed, self.st_scan) = (i, armed, n);
            }
        }
        let Some(t) = self.st_found else {
            if self.untrig_ok() && now >= self.deadline && wr >= self.screen as u64 {
                return self.stream_emit(now, None);
            }
            return None;
        };
        // A STOP's capture past its deadline: the screen's post part only.
        let need = t + if self.stop_req && now >= self.deadline { self.hw_split().1 } else { self.rec_split().1 } as u64;
        if wr < need {
            if (need - wr) * 1_000_000 / fs > STREAM_SPIN_US {
                return None;
            }
            // Bounded (a stalled DMA must not hang the loop): ~10 cycles per
            // pass, 200 MHz -> far beyond STREAM_SPIN_US.
            let mut k = 0u32;
            loop {
                match self.stream_wr(now) {
                    Some(w) if w >= need => break,
                    None => {
                        self.halt();
                        return None;
                    }
                    _ => {}
                }
                k += 1;
                if k > 400_000 {
                    return None;
                }
            }
        }
        self.stream_emit(now, Some(t))
    }

    /// Stop the stream, linearise the ring (oldest sample first) and emit the
    /// screen around absolute crossing `t` (None: the newest screen).
    pub(super) fn stream_emit(&mut self, now: u64, t: Option<u64>) -> Option<Frame<'static>> {
        self.halt();
        let Some(wr) = self.stream_wr(now) else { return None };
        let cap = self.cap();
        let (mut off, mut len) = self.span(wr >= cap as u64, self.roll_last_wr);
        // Coded ring, Single / DIGitize: the record is rec_split's pre part
        // before the trigger (the ring keeps more after a long wait), as
        // hw_trim; a STOP's capture keeps all.
        if let (Some(t), true) = (t, rg().pk && !self.stop_req && (self.s.mode == TrigMode::Single || self.one_shot)) {
            let d = (len as u64).saturating_sub(wr.saturating_sub(t) + self.rec_split().0 as u64) as usize;
            off += d;
            len -= d;
        }
        if len < self.screen {
            self.stored_valid = false;
            return None;
        }
        let base = wr - len as u64;
        self.rec_base = base;
        let (pre, post) = self.hw_split();
        let start = match t {
            Some(t) if t >= base + pre as u64 && t + post as u64 <= wr => (t - base) as usize - pre,
            // Pre-trigger part overwritten (the stop came too late): restart.
            Some(_) => {
                self.stored_valid = false;
                return None;
            }
            None => len - self.screen,
        };
        let trig = t.map(|_| start + pre);
        self.snapshot_mark(off, len, start + self.screen / 2, trig, false, 0);
        self.emit(start, trig)
    }

    /// Roll (packed ring: TB_ROLL's rate is below PK_FS): every 100 ms,
    /// min/max of 400 columns over the latest screen.
    pub(super) fn roll_poll(&mut self, now: u64) -> Option<Frame<'static>> {
        if !self.pk_drain(now) {
            self.halt();
            return None;
        }
        if now < self.roll_next {
            return None;
        }
        self.roll_next = now + 100;
        // The columns pk_drain keeps.
        self.cols_frame(self.sample_rate())
    }
}
