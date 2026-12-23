//! The multimeter's protections (dmm.rs `Dmm`): the misconnect sentinel's
//! settings, the fuse check, OVERLOAD, the auto-off's suspend, the HY3131
//! watchdog, the A-jack probe.

use super::*;

impl Dmm {
    /// DMM analog rail off (true) / back on (false: the HY3131 configuration
    /// is rewritten RAIL_SETTLE_MS later, by `poll`: the chip lost power and
    /// ignores writes until its supply is up). The deadline moves at once,
    /// so a host READ? waits for the first reading after the wake.
    pub fn set_suspended(&mut self, clk: &mut Clock, off: bool) {
        if off != self.suspended {
            self.suspended = off;
            self.wake_at = 0;
            if !off {
                self.wake_at = clk.now_ms() + RAIL_SETTLE_MS;
                self.deadline = self.wake_at + self.wake_settle();
            }
        }
    }

    /// Settle after a rail wake: the AC node (the AC rows, AC+DC, the power
    /// meter) starts over from a powered-down front end; device e656df3, AC V
    /// on a 4.77 V rms square: the first reading +8 %, +0.4 % after 1.1 s.
    /// A host READ? waits for this.
    pub(super) fn wake_settle(&self) -> u64 {
        if self.pw.on || self.acdc || matches!(self.mode, 0 | 2 | 4..=6) { 2_000 } else { 450 }
    }

    /// The rail came up and the row is not rewritten yet.
    pub fn waking(&self) -> bool {
        self.wake_at != 0
    }

    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// Wrong-connection alerts enabled (sentinel::M_*; Settings, SCPI
    /// SYST:ALER:ENAB). A change rewrites the row: a disabled sentinel
    /// leaves the stock row untouched.
    pub fn set_alert_mask(&mut self, clk: &mut Clock, mask: u8) {
        let mask = mask & sentinel::M_ALL;
        if mask == self.sent.mask {
            return;
        }
        let rows = (mask ^ self.sent.mask) & sentinel::M_JACK != 0;
        self.sent.set_mask(mask);
        if rows && !self.suspended && self.mode != 255 {
            self.write_config(clk);
            self.deadline = self.deadline.max(clk.now_ms() + 200);
        }
    }

    pub fn alert_mask(&self) -> u8 {
        self.sent.mask
    }

    /// DBG:SENTinel:VARiant: a device-check variant of the sentinel rows
    /// (sentinel::VAR_*), applied by rewriting the current row.
    pub fn set_sent_variant(&mut self, clk: &mut Clock, v: u8) {
        sentinel::set_variant(v);
        if !self.suspended && self.mode != 255 {
            self.write_config(clk);
            self.deadline = self.deadline.max(clk.now_ms() + 200);
        }
    }

    /// Bottom button press (FUN_0803e108..e1a8 -> m+0xf..0x14, consumed by
    /// FUN_08013262, app_decompile.c:14575): enter the function, or cycle its
    /// sub-mode when it is already active. The in-function cycle is also what
    /// the stock does on a PD6 click while the touch lock is on (FUN_08013134).
    ///   V: DC -> AC -> AC+DC -> DC (`set_sub`), the range is kept, in mV it
    ///      becomes r1; from elsewhere DC V r0.
    ///   A: the same cycle in the same unit, range % 2; from elsewhere DC mA
    ///      (mode 8) with the old range % 2.
    ///   ohm: again toggles m+8 (range and manual kept); from elsewhere r6 auto.
    ///   cap: from elsewhere r0 auto; again does nothing.
    ///   cont/diode: diode first, then 11 <-> 12. Hz/temp: 14 first, 14 <-> 15.
    // ---------------------------------------------------------- fuse check

    /// Start the fuse check (doc 4.3 / 4.7; SYST:FUSE:TEST, the Current
    /// Settings page): ohm on the 600 ohm range, manual, the stock row (no
    /// sentinel: the check drives the ohm current through the A-jack shunt
    /// on purpose), PE = 2 as every ohm row. The function before comes back
    /// after FUSE_READINGS readings (the power meter: re-entered, its energy
    /// restarts; a manual DMM range: kept).
    pub fn fuse_start(&mut self, clk: &mut Clock) {
        let now = clk.now_ms();
        let prev = self.fuse_job.take();
        self.ovl_clear(now);
        let job = match prev {
            Some(j) => FuseJob { t0: now, n: 0, ..j },
            None => FuseJob {
                func: self.func(),
                back: (self.manual && !self.acdc && !self.pw.on).then_some((self.mode, self.range)),
                t0: now,
                n: 0,
            },
        };
        self.acdc = false;
        self.cpl_auto = false;
        self.fuse_job = Some(job);
        self.fuse_res = sentinel::FuseRes::Busy;
        self.manual = true;
        self.set(clk, 10, 1, 600);
    }

    /// Abort a running check (the dialog's Cancel / a key): back to the
    /// function before, the result Idle.
    pub fn fuse_cancel(&mut self, clk: &mut Clock) {
        if let Some(j) = self.fuse_job.take() {
            self.fuse_res = sentinel::FuseRes::Idle;
            self.fuse_restore(clk, j);
        }
    }

    pub fn fuse_state(&self) -> sentinel::FuseRes {
        self.fuse_res
    }

    pub(super) fn fuse_restore(&mut self, clk: &mut Clock, j: FuseJob) {
        self.select(clk, j.func);
        if let Some((m, r)) = j.back {
            self.manual = true;
            self.set(clk, m, r, 450);
        }
    }

    /// Per poll while the check runs: count the final, vetted ohm readings
    /// (FUSE_READINGS), decide on the last one, or give up after
    /// FUSE_TIMEOUT_MS.
    pub(super) fn fuse_step(&mut self, clk: &mut Clock, now: u64, rd: Option<&Reading>) {
        let Some(mut j) = self.fuse_job else { return };
        let res = match rd {
            Some(r) if self.mode == 10 && !r.prov && self.ohm_agreed => {
                j.n += 1;
                (j.n >= FUSE_READINGS).then(|| sentinel::fuse_verdict(r.si, r.main.ol))
            }
            _ => None,
        };
        let res = res.or_else(|| (now.saturating_sub(j.t0) > FUSE_TIMEOUT_MS).then_some(sentinel::FuseRes::NoReading));
        match res {
            Some(v) => {
                self.fuse_job = None;
                self.fuse_res = v;
                self.fuse_restore(clk, j);
            }
            None => self.fuse_job = Some(j),
        }
    }

    // ------------------------------------------------------------ OVERLOAD

    /// The latch lets the autorange use shunt `unit` (sentinel::shunt_of).
    pub(super) fn ovl_allows(&self, unit: u8) -> bool {
        self.ovl.map_or(true, |o| unit < o.barred)
    }

    /// A user range / function / AUTO choice ends the latch (the caller
    /// applies the new choice) and drops a running fuse check (no restore:
    /// the user chose something else).
    pub(super) fn ovl_clear(&mut self, now: u64) {
        if self.ovl.take().is_some() {
            self.sent.set_overload(now, false);
        }
        // The A-jack protection latch: the user acted; it ends once the
        // current is gone too (`aprot_poll`).
        if let Some(a) = &mut self.aprot {
            a.ack = true;
        }
        if self.fuse_job.take().is_some() {
            self.fuse_res = sentinel::FuseRes::Idle;
        }
    }

    /// The OVERLOAD rule (sentinel::overload_trips) after a reading on shunt
    /// `unit` of the current DMM mode, `over` = above 1.03 x the range:
    /// manual range -> the 10 A range at once, latched with the alert; AUTO
    /// / AUTO+ -> a quiet hop to the A shunt (below). True = the row was
    /// rewritten (the caller drops the reading).
    pub(super) fn ovl_trip(&mut self, clk: &mut Clock, unit: u8, over: bool) -> bool {
        if !sentinel::overload_trips(unit, self.range.max(0) as u8, self.manual, over) {
            return false;
        }
        if !self.manual {
            // AUTO (owner 2026-10-22; the power meter's rule, doc 3.14): the
            // uA / mA shunt's top range over is a normal up-range, in one
            // hop to the A shunt's 6 A range (no stop on the mA shunt after
            // uA: neither has a fuse of its own), no latch, alert or beep;
            // the walk down follows as usual (> 6.18 A: one more step to
            // 10 A). A AUTO coupling enters on DC mA r0 (stock), so AC 1 A
            // there tripped the red OVERLOAD at once (couptest `iac`).
            if matches!(self.mode, 4..=6) && !self.acdc {
                self.set(clk, 4, 0, 650);
            } else {
                // DC, and AC+DC from either phase (its DC phase first).
                self.set(clk, 7, 0, 250);
            }
            return true;
        }
        let back = match self.ovl {
            Some(o) => o.back,
            None => self.manual.then_some((self.mode, self.range)),
        };
        let barred = self.ovl.map_or(unit, |o| o.barred.min(unit));
        let bu = back.and_then(|(m, r)| sentinel::shunt_of(m).map(|u| (u, r.max(0) as u8)));
        let sticky = self.ovl_sticky(clk.now_ms());
        self.ovl = Some(Ovl { barred, back, thr: sentinel::overload_release_thr(barred, bu), low_since: None, sticky });
        // The 10 A range: manual when the user had a manual range (it comes
        // back on release), else auto with the shunt floor (`ovl_allows`).
        self.manual = back.is_some();
        if matches!(self.mode, 4..=6) && !self.acdc {
            self.set(clk, 4, 1, 650);
        } else {
            // DC, and AC+DC from either phase (its DC phase first).
            self.set(clk, 7, 1, 250);
        }
        self.sent.set_overload(clk.now_ms(), true);
        true
    }

    /// A new / renewed latch is sticky: tripped again soon after a timed
    /// release, or an existing latch already was.
    pub(super) fn ovl_sticky(&self, now: u64) -> bool {
        self.ovl.map_or(false, |o| o.sticky) || self.ovl_rel_t.is_some_and(|t| now.saturating_sub(t) < sentinel::OVL_RETRIP_MS)
    }

    /// Latch release: `i` (A, the reading's magnitude; `ol` = over range)
    /// below the threshold for OVL_RELEASE_MS -> back to the manual range
    /// it left, or (auto) the floor goes.
    pub(super) fn ovl_release(&mut self, clk: &mut Clock, now: u64, i: f32, ol: bool) {
        let Some(mut o) = self.ovl else { return };
        if o.sticky || ol || !(i < o.thr) {
            o.low_since = None;
            self.ovl = Some(o);
            return;
        }
        let t0 = *o.low_since.get_or_insert(now);
        if now.saturating_sub(t0) < sentinel::OVL_RELEASE_MS {
            self.ovl = Some(o);
            return;
        }
        self.ovl = None;
        self.ovl_rel_t = Some(now);
        self.sent.set_overload(now, false);
        if let Some((m, r)) = o.back {
            if self.pw.on {
                self.pw.ik = m.min(5);
                self.pw.keep = 2;
                self.pw_apply(clk);
            } else {
                self.manual = true;
                self.set(clk, m, r, if matches!(m, 4..=6) { 650 } else { 250 });
            }
        }
    }

    // ----------------------------------------------------------------- poll

    /// The rail wake and the stall watchdog, before each poll; true = it
    /// (re)started the row (no reading this poll). With no reading for
    /// WD_CHECK_MS past the deadline it reads R2A..R31 back (every
    /// WD_CHECK_MS): all 0x00 / 0xFF where the row has other bytes = the chip
    /// lost power (a POR) after the row went out -> rewrite it. No reading
    /// for 8 x the reading period (WD_IDLE_MS at least; not in capacitance,
    /// whose ramp may wait on a discharge) -> restart too. A gap in the polls
    /// (the logger owns the chip; it restarts the row) restarts the timer.
    #[inline(always)]
    pub(super) fn watchdog(&mut self, clk: &mut Clock, now: u64) -> bool {
        if self.wake_at != 0 {
            return self.wd_slow(clk, now, 0);
        }
        // (the jack check's row has AD1 off: no reading, no stall; the
        // A-PROT probe's keeps AD1, sentinel `probe_row`)
        if now.saturating_sub(self.wd_poll) > 500 || (self.probe && self.jack_mode()) {
            self.wd_t = now;
        }
        self.wd_poll = now;
        let idle = now.saturating_sub(self.wd_t.max(self.deadline()));
        idle >= WD_CHECK_MS && now >= self.wd_chk && self.wd_slow(clk, now, idle)
    }

    /// `watchdog`'s rare part (.cold, link-native.x): the wake (`idle` 0)
    /// and the read-back.
    #[inline(never)]
    pub(super) fn wd_slow(&mut self, clk: &mut Clock, now: u64, idle: u64) -> bool {
        if self.wake_at != 0 {
            if now < self.wake_at {
                return true;
            }
            self.wd_n[0] = self.wd_n[0].wrapping_add(1);
            self.start(clk);
            self.deadline = self.deadline.max(now + self.wake_settle());
            return true;
        }
        self.wd_chk = now + WD_CHECK_MS;
        let mut b = [0u8; 8];
        hy::read(CHK_AT as u8 + hy::R_CFG, &mut b);
        let lost = b != self.chk && (b == [0; 8] || b == [0xFF; 8]);
        let silent = self.mode != 13 && idle > WD_IDLE_MS.max(8 * self.period_ms as u64);
        if !(lost || silent) {
            return false;
        }
        let k = if lost { 1 } else { 2 };
        self.wd_n[k] = self.wd_n[k].wrapping_add(1);
        self.start(clk);
        true
    }

    /// The first poll past the settle of a new row: the sentinel counts
    /// samples from sentinel::BLANK_SETTLED_MS on (Sentinel::rearm), and
    /// the peak hold (on since the row went out, so it holds the switch:
    /// relays, the converter's first results, the front end settling) is
    /// cleared. AC+DC: called at sentinel::BLANK_ROW_MS instead (`poll`),
    /// only the peak hold restarts; the comparator is sampled through the
    /// phase settles and the hold spans them, so A-JACK / V-JACK? do not
    /// lapse over a phase (their clear times are 1 s / 0.5 s).
    pub(super) fn sent_rearm(&mut self, now: u64) {
        self.sent_arm = false;
        if !self.acdc {
            self.sent.rearm(now);
        }
        if (matches!(self.sent.kind, Kind::PeakA | Kind::PeakV | Kind::Ad2A) || self.sent.neg) && !self.pw.on {
            self.pkh_due = 0;
            self.pk_t = now;
            hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
            hy::write(0x29, &[self.r29]);
        }
    }

    /// A-jack protection (doc 4.8, sentinel::aprot_trips), per poll in the
    /// DC V / mV / ohm / temperature functions: the probe goes in with the
    /// first comparator hit window (a row rewrite, AD1 last); every WIN_MS
    /// its AD2 peak gives the A-jack current. Over the limit -> PE0 = 1 (the
    /// 10 mohm shunt) at once and the latch (red A-PROT); latched, it ends
    /// when the user acted and the current stayed below APROT_GONE_A for
    /// APROT_GONE_MS. Without hits and without the latch the probe leaves.
    pub(super) fn aprot_poll(&mut self, clk: &mut Clock, now: u64) {
        let run = self.sent.run_since();
        // DC mV's V_GATE (`v_side`, from its AD1 results): the probe goes in
        // only once the gate has a verdict of this run (DC mV's A-PROT trip
        // needs one anyway); that verdict stands while the probe runs, and
        // the row's results (AD1 keeps converting, sentinel `probe_row`)
        // update it.
        let mv = self.mode == 3;
        if self.probe && mv {
            self.sent.v_side_hold(now);
        }
        if !self.probe {
            // (on a run the comparator saw: one of the negative leg alone
            // keeps AD2 on PB1, sentinel `cmp_run`)
            if self.sent.cmp_run().is_some() && self.sent.kind == Kind::CmpA && self.probe_ok() && (!mv || self.sent.v_free()) {
                self.probe = true;
                self.probe_rewrite(clk, 120);
            }
            return;
        }
        if self.aprot.is_none() && run.is_none() && !matches!(self.sent.alert, Alert::AJack) {
            self.probe = false;
            self.probe_rewrite(clk, 120);
            return;
        }
        // The row was just written: AD2 restarts (its first results, and a
        // hold the rewrite did not clear, are not the A-jack current: device
        // d8e249d latched A-PROT with the A jack open, 15 mA after it, on
        // the first window's peak). Clear the hold once it settled; the
        // first window counts from there.
        if self.probe_settle {
            if now.saturating_sub(self.pk_t) >= sentinel::PROBE_SETTLE_MS {
                self.probe_settle = false;
                self.pk_t = now;
                hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
                hy::write(0x29, &[self.r29]);
            }
            return;
        }
        if now.saturating_sub(self.pk_t) < sentinel::WIN_MS {
            return;
        }
        self.pk_t = now;
        let mut b = [0u8; 6];
        hy::read(0x0E, &mut b);
        hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
        hy::write(0x29, &[self.r29]);
        if self.jack_mode() {
            // the jack check's row (ohm / resistive temperature): no A-PROT;
            // the 6 / 60 Mohm rows' line (sentinel JACK_OWN_V)
            let line = if self.mode == 10 && self.range >= 5 { sentinel::JACK_OWN_V } else { f32::NEG_INFINITY };
            self.sent.jack_result(now, true, hy::s24(&b[0..3]), hy::s24(&b[3..6]), line);
            return;
        }
        let amps = sentinel::probe_amps(hy::s24(&b[0..3]), hy::s24(&b[3..6]));
        self.sent.probe_a = amps;
        let (skip, g) = sentinel::probe_glitch(self.probe_glitch, amps);
        self.probe_glitch = g;
        if skip {
            return;
        }
        match &mut self.aprot {
            Some(a) => {
                if amps >= sentinel::APROT_GONE_A {
                    a.low_since = None;
                } else if a.ack && now.saturating_sub(*a.low_since.get_or_insert(now)) >= sentinel::APROT_GONE_MS {
                    self.aprot = None;
                    self.sent.set_aprot(now, false);
                    self.probe = false;
                    self.probe_rewrite(clk, 250);
                }
            }
            // Only while the comparator still sees the current: a real one
            // through the 47.5 ohm chain is far above its window (5 mA =
            // 0.24 V at PB1), so a probe reading without hits is not one.
            // DC mV: not while its own V side says driven or has not said
            // free since the run began (V_GATE: a 66 kHz signal on V-COM put
            // the probe on PB2 over APROT_NOW_A with the A jack empty).
            None if run.is_some() => {
                let hot = run.map_or(0, |t| now.saturating_sub(t));
                if sentinel::aprot_trips(amps, hot) && self.sent.v_free() {
                    relay_pe(0);
                    self.aprot = Some(AProt { ack: false, low_since: None });
                    self.sent.aprot_ms = hot.min(u32::MAX as u64) as u32;
                    self.sent.set_aprot(now, true);
                }
            }
            None => {}
        }
    }

    /// The probe goes in / out (`aprot_poll`): the same function, range and
    /// comparator node (PB1), only OP2 / AD2 change, so the sentinel's
    /// switch blank (sentinel::BLANK_ROW_MS / BLANK_SETTLED_MS) does not
    /// apply: it would add ~0.2 s to A-JACK / A-PROT at every probe entry.
    pub(super) fn probe_rewrite(&mut self, clk: &mut Clock, settle: u64) {
        self.write_config(clk);
        let now = clk.now_ms();
        self.deadline = now + settle;
        self.sent.unblank(now);
        self.sent_arm = false;
    }

    /// The function can carry the A-jack probe: DC V / mV, not AC+DC (its
    /// phases rewrite the row), not during the fuse check. Not ohm /
    /// temperature (device 22c85ba, A jack open): there the probe follows
    /// the V input, ~0.34 A per volt on V-COM (5 V DC read 1.7 A, 10 V 3.1 A,
    /// the 0..9.6 V square up to 37 A) and latched A-PROT; those rows keep
    /// the comparator's A-JACK only (doc 4.8).
    /// Also the ohm / resistive temperature rows, which carry the jack
    /// check's row in its place (`jack_mode`; never A-PROT there).
    pub(super) fn probe_ok(&self) -> bool {
        // (not 600 Mohm: its phases toggle ENAD1, and AD1 stays off with
        // the probe's / jack check's AD2 on, sentinel `ad2_with_ad1`)
        (matches!(self.mode, 1 | 3) || self.jack_mode()) && !self.acdc && self.fuse_job.is_none() && !is_ohm600(self.mode, self.range)
    }

    /// V_GATE (AC mV), per result: `dc` = |LPF|, `ac` = sqrt(2) x RMS (mV).
    /// Driven (a source on V-COM, not the open V jack of an A-jack current):
    /// - the node's peak estimate dc + ac far beyond the range (MV_DRV_K);
    /// - a DC level on the node above MV_DC_DRV_MV (the row is DC-coupled;
    ///   the 0 / 9.5 V square at 66 kHz, clipped by the mV input: 0.51 V,
    ///   under 1.5 x 600 mV, with an RMS of ~30 mV; device 2026-10-26);
    /// - plain AC mV: the frequency counter above sentinel::V_HF_KHZ; a
    ///   "free" verdict is dated where the counter's evidence ends
    ///   (`Freq::hf_t`: a whole gate's start, or the last check that found
    ///   the gate open; none yet in this row: no verdict), so a signal that
    ///   starts within a run is judged by counts taken after it (emulator
    ///   acmv-hf60). Since the reciprocal gate (#43) an open input's gate
    ///   runs 2.2 s; its result alone put A-JACK at ~2.8 s after DC V ->
    ///   AC mV (switchtest real-ajack-pickup);
    /// - AC+DC mV: its DC phase's last result over the range (`mv_dc_drv`;
    ///   device 185c066: after a source went off the open input read OL and
    ///   the AC phase's results "free" while PB1 hit, a false A-JACK).
    ///
    /// A one-sided level on PB1 above sentinel::PK_DC_THR and above the
    /// node's |LPF| (the AD1 hold of this result) = the level sits on PB1,
    /// not on the V input: a current in A, "free" whatever the above say
    /// (device 2026-10-26, 20 mA in A, V open: the readout OL, ~50 kHz on
    /// the open input, no A-JACK; DC mV read +139 mV there). The V-COM
    /// cases measured put less there (66 kHz: ~28 mV against an LPF of
    /// 0.51 V; ~5-15 V DC: -89 mV, the node clamped). An A-JACK on this
    /// verdict is badge only (`soft`). `ac` NaN: a result over the
    /// converter range, which gives only that verdict.
    #[inline(never)] // .cold (link-native.x): per AC mV result
    pub(super) fn mv_vside(&mut self, now: u64, dc: f32, ac: f32) {
        let pb1 = sentinel::pk_level(self.sent.pk.0, self.sent.pk.1);
        let ovr = pb1 > sentinel::PK_DC_THR && pb1 as f32 > dc * sentinel::PK_CODES_PER_MV;
        // (an A-JACK on this evidence: badge only, no danger alarm: `soft`)
        self.sent.soft = ovr;
        if ovr {
            self.sent.v_side(now, false);
            return;
        }
        if ac.is_nan() {
            return;
        }
        let lim = self.factor() * if self.range > 0 { 100.0 } else { 10.0 };
        let drv = dc + ac > sentinel::MV_DRV_K * lim
            || dc > sentinel::MV_DC_DRV_MV
            || (self.acdc && self.mv_dc_drv)
            || (!self.acdc && self.freq.f_khz > sentinel::V_HF_KHZ);
        if drv || self.acdc {
            self.sent.v_side(now, drv);
        } else if self.freq.hf_ok {
            // (dated where the counter's evidence ends: `Freq::hf_t`)
            let t = now.saturating_sub((now as u32).wrapping_sub(self.freq.hf_t) as u64);
            self.sent.v_side_at(now, t, false);
        }
    }

    /// The probe's row is the jack check's (sentinel `jack_row`): ohm and
    /// the resistive temperature sensors.
    pub(super) fn jack_mode(&self) -> bool {
        self.mode == 10 || (self.mode == 15 && self.t_sensor != 0)
    }

    /// Continuity's jack check (sentinel JACK CHECK), per poll while the
    /// AD2 sentinel's window is due: AD2 is switched to OP1O - PB3 at IG 0.5
    /// (R25 / R27; AD2 stays on, AD1 untouched), the hold cleared
    /// PROBE_SETTLE_MS later, read one WIN_MS after that, then AD2 goes back
    /// to PB1 and its hold is cleared PROBE_SETTLE_MS later. True = the
    /// window belongs to the check (no PB1 sample).
    #[inline(never)] // .cold (link-native.x): only while PB1 hits (a fault)
    pub(super) fn cont_jack(&mut self, now: u64) -> bool {
        if self.jwin == 0 {
            self.r25 = hy::read1(0x25);
            hy::write(0x25, &[self.r25 & sentinel::JACK_R25_MASK]);
            hy::write(0x27, &[sentinel::R27_OP1O_PB3]);
            self.jwin = 1;
            self.pk_t = now;
            return true;
        }
        let dt = now.saturating_sub(self.pk_t);
        match self.jwin {
            1 | 3 if dt >= sentinel::PROBE_SETTLE_MS => {
                hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
                hy::write(0x29, &[self.r29]);
                self.pk_t = now;
                self.jwin = if self.jwin == 1 { 2 } else { 0 };
            }
            2 if dt >= sentinel::WIN_MS => {
                let mut b = [0u8; 6];
                hy::read(0x0E, &mut b);
                hy::write(0x25, &[self.r25]);
                hy::write(0x27, &[sentinel::R27_OP2O_PB3]);
                self.sent.jack_result(now, false, hy::s24(&b[0..3]), hy::s24(&b[3..6]), f32::NEG_INFINITY);
                self.pk_t = now;
                self.jwin = 3;
            }
            _ => {}
        }
        true
    }
}
