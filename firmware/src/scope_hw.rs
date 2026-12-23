//! The scope engine: the converter, its DMA and the hardware trigger (methods
//! of `Scope`, scope.rs).

use super::*;

impl Scope {
    /// Before a reset (App::quiesce_for_reset): the acquisition hardware off.
    pub fn stop_hw(&mut self) {
        self.halt();
    }

    /// The acquisition still runs: RUN, or a STOP waiting for its capture
    /// (`stop_req`: `s.run` stays on until it is in; the DMM CH2 keeps its
    /// stream for that frame).
    pub fn acquiring(&self) -> bool {
        self.s.run
    }

    /// Stop the acquisition hardware (timers + DMA). Leaves BUF and the stored
    /// record state alone.
    pub(super) fn halt(&mut self) {
        // A running ring: whether it has wrapped, taken before the stop. A
        // stream disabled by software sets its TCIF (RM0090 "DMA transfer
        // suspension"; the GD32F4 does too, device 2026-10-26), so after it
        // every stopped ring read as wrapped: the stale slots past the
        // write position (the previous record, already packed) joined the
        // record and were packed again (garbage at its start). NDTR first,
        // then the flag: a wrap between the two reads sets the flag, one
        // after them moves the write position back.
        let live = (unsafe { r32(S4) } & 1) != 0;
        let wr0 = self.raw_wr();
        let tc = self.raw_tc();
        unsafe {
            modify32(TIM1, 1, 0);
            modify32(TIM8, 1, 0);
            w32(S4, 0);
            w32(S3, 0);
            crate::mmio::wait_eq(S4, 1, 0);
            crate::mmio::wait_eq(S3, 1, 0);
        }
        if live {
            rg().wrap = tc || self.raw_wr() < wr0;
        }
        if self.busy && rg().fast {
            self.fast_end();
        }
        self.hw.disarm();
        self.hw_mode = false;
        self.stream = false;
        self.busy = false;
        self.rolling = false;
    }

    /// STOP at once (roll, the wave view, a second STOP while the capture
    /// of the first is pending: `apply`): keep the frame the user is
    /// looking at, and always leave a stored record for Save CSV / the
    /// stopped zoom when samples exist.
    ///  * Roll: the roll display is the newest data in BUF, so linearise it.
    ///  * Nothing in flight: the stored record is the last frame poll() showed,
    ///    or the complete record it did not show (`finish`: no trigger in it;
    ///    the screen stays frozen as drawn, as below). Before this, a STOP
    ///    between such a record and the next start left no record (device,
    ///    100 us/div, a 1 kHz square: the 0.8 ms trigger window misses the
    ///    edge in about 1 record of 5; WAV:PRE? 0 points about 1 STOP in 8).
    ///  * A complete linear record in flight: treated exactly as poll() would
    ///    (trigger search and the Auto/Normal/Single show rule); a frame
    ///    poll() would have shown becomes the stored record and is drawn.
    ///  * Anything else in flight (a partial linear record, a record poll()
    ///    would have discarded, the circular hardware-trigger / stream ring)
    ///    has already overwritten the displayed frame in BUF, so the samples
    ///    captured so far (oldest first) become an untriggered stored record,
    ///    anchored on the newest screen. The screen stays frozen as drawn (as
    ///    the stock STOP does) until a zoom / pan re-renders the record
    ///    (returns false: no re-render for the STOP press itself). Before
    ///    this, STOP mid-acquisition left no record ("No record to save";
    ///    coordinator 2026-10-21): with Auto and no trigger event, nearly
    ///    every STOP lands mid-acquisition.
    pub(super) fn freeze(&mut self, now: u64) -> bool {
        if self.wave {
            return self.wave_freeze();
        }
        let was_busy = self.busy;
        let was_rolling = self.rolling;
        let was_hw = self.hw_mode;
        let was_stream = self.stream;
        self.halt();
        if !was_busy {
            return self.stored_drawn;
        }
        // Read after the stop: the DMA was still running before it.
        let ndtr = unsafe { r32(S4 + 0x04) } as usize;
        self.stored_valid = false;
        let head = if was_hw { HEAD_HW } else { 0 };
        let pk = rg().pk;
        let Some((wr, wrapped)) = self.pos(now) else { return true };
        let fast = rg().fast;
        let (off, len) = if was_rolling || was_stream || was_hw {
            self.span(wrapped, wr)
        } else if if pk { self.roll_written >= self.rec as u64 } else if fast { wrapped || wr >= self.rec } else { ndtr == 0 } {
            // Shown: drawn now; else kept untriggered (`finish`).
            return self.finish(now).is_some();
        } else if pk || fast {
            self.span(wrapped, wr)
        } else {
            // Samples written so far, less the discarded front (DMA.pre).
            let n = self.rec + self.lin_pre;
            (0, (n - ndtr.min(n)).saturating_sub(self.lin_pre))
        };
        if was_stream && !pk {
            // GEN / CH2: the raw ring's first stored sample, absolute.
            self.rec_base = self.stream_wr(now).unwrap_or(0).saturating_sub(len as u64);
        }
        if was_rolling {
            self.snapshot_mark(off, len, len.saturating_sub(1), None, true, 0);
            return true;
        }
        self.snapshot_mark(off, len, len.saturating_sub(self.screen / 2), None, false, head);
        false
    }

    /// Pack a raw record (once), then mark ring slots off .. off + len as
    /// the stored record, captured with the current settings (fs, range).
    /// `head`: the record's first samples are the acquisition's first
    /// conversions, stale (HEAD_HW, the comparator ring; held at the next
    /// one's code before packing, as dlog::scope_hold_head), 0: none (a
    /// linear record dropped its stale samples in DMA.pre; stream, roll,
    /// the coded ring at <= PK_FS, wave view).
    pub(super) fn snapshot_mark(&mut self, off: usize, len: usize, anchor: usize, trig: Option<usize>, roll: bool, head: usize) {
        let r = rg();
        if r.raw {
            r.raw = false;
            pack10::pack_in_place(base(), ((off + len).min(ringn()) + 3) & !3);
        }
        if !r.pk && head > 0 && len > head {
            let cap = self.cap();
            let v = pack10::get(base(), (off + head) % cap);
            for i in 0..head {
                let b = (off + i) % cap * 10;
                pack10::set_at(base(), b >> 3, (b & 7) as u32, v);
            }
        }
        r.off = off;
        // The coded ring's views: cap 0 (pack10::Codes).
        r.cap = if r.pk { 0 } else { self.cap() };
        if len < 2 {
            self.stored_valid = false;
            return;
        }
        self.stored_len = len;
        self.stored_fs = self.sample_rate();
        self.stored_tb = self.s.tb as u8;
        self.stored_range = self.s.range;
        self.stored_vdiv = self.s.vdiv1();
        self.stored_pos = self.s.pos;
        self.stored_s = self.s;
        self.stored_tv = self.trig_volts();
        self.stored_rv = self.runt_volts();
        self.stored_wvd = wv().sc.vdiv;
        self.stored_roll = roll;
        self.stored_drawn = true;
        self.stored_anchor = anchor.min(len - 1);
        self.stored_trig = trig;
        self.stored_ab = (wv().sc.a, wv().sc.b);
        // Absolute index of the record's first sample: the coded ring
        // counts from start(); a raw ring: rec_base.
        let rb = if r.pk { off as u64 } else { self.rec_base };
        self.stored_gen = self.gsync.filter(|g| g.1 == crate::gen::epoch()).map(|(g, _)| {
            let mut g = g;
            g.t0 += rb as f64 * g.s;
            g.t0 = crate::gen::wrap(g.t0, g.q);
            g
        });
        self.stored_t0 = self.t_s0.map(|t| t.wrapping_add((rb as f64 * self.t_step as f64) as u64 as u32));
        self.stored_valid = true;
        self.rec_gen = self.rec_gen.wrapping_add(1);
    }

    /// Size of the ring in flight (samples).
    pub(super) fn cap(&self) -> usize {
        let r = rg();
        if r.pk {
            pcap()
        } else if r.fast {
            r.cap
        } else {
            ringn()
        }
    }

    /// The ring's samples oldest first, (first slot, count), from the next
    /// slot `wr` and whether it has wrapped.
    /// The coded ring (pk): its live samples.
    pub(super) fn span(&self, wrapped: bool, wr: usize) -> (usize, usize) {
        if rg().pk {
            return (crate::cring::first() as usize, crate::cring::live() as usize);
        }
        if wrapped { (wr % self.cap(), self.cap()) } else { (0, wr) }
    }

    /// Coded ring: the staging samples the DMA wrote since the last call
    /// into it (cring.rs; absolute count in roll_written). False when the gap since
    /// then overran the staging ring (samples lost: the caller stops; the
    /// next poll starts a new acquisition).
    pub(super) fn pk_drain(&mut self, now: u64) -> bool {
        let r = rg();
        let wr = (STG - unsafe { r32(S4 + 0x04) } as usize % (STG + 1)) % STG;
        // ms * S/s in u32 (fs <= PK_FS): samples in the gap, x 1000.
        let lost = (now.saturating_sub(r.t).min(100_000) as u32) * self.sample_rate() + 64_000 >= STG as u32 * 1000;
        r.t = now;
        // SAFETY: the staging ring at the top of the memory (`start`).
        let stg = unsafe { core::slice::from_raw_parts(recmem::at(stg0()), STG) };
        let (mut rd, mut n) = (r.rd, self.roll_written);
        // Roll: the columns' min / max as the samples come (as wave_drain;
        // roll_poll draws them without reading the ring).
        let roll = self.rolling;
        let cols = unsafe { &mut *core::ptr::addr_of_mut!(ROLL_COLS) };
        let w = wv();
        let (per, mut acc, mut rn) = (w.per, w.racc, w.rn);
        while rd != wr {
            let c = stg[rd] & 0x3FF;
            crate::cring::push(c);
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
            rd = if rd + 1 == STG { 0 } else { rd + 1 };
            n += 1;
        }
        r.rd = rd;
        (w.racc, w.rn) = (acc, rn);
        self.roll_written = n;
        !lost
    }

    /// Stop the circular ring in flight: its samples oldest first, (first
    /// slot, count); (0, 0) when the packed staging ring overran.
    #[inline(never)]
    pub(super) fn halt_span(&mut self, now: u64) -> (usize, usize) {
        self.halt();
        match self.pos(now) {
            Some((wr, wrapped)) => self.span(wrapped, wr),
            None => (0, 0),
        }
    }

    /// The circular ring in flight: (next slot, wrapped at least once);
    /// None when the packed staging ring overran (pk_drain).
    pub(super) fn pos(&mut self, now: u64) -> Option<(usize, bool)> {
        if rg().pk {
            // The written count; "wrapped": the oldest samples are gone.
            return self.pk_drain(now).then(|| (self.roll_written as usize, crate::cring::first() != 0));
        }
        if rg().fast {
            let cap = self.cap() as u64;
            return self.fast_n().map(|n| ((n % cap) as usize, n >= cap));
        }
        // HISR TCIF4 while it runs: the ring has wrapped at least once;
        // stopped: as `halt` saw it.
        let wr = self.raw_wr();
        Some((wr, if (unsafe { r32(S4) } & 1) != 0 { self.raw_tc() } else { rg().wrap }))
    }

    /// Raw ring: the next slot the DMA writes.
    pub(super) fn raw_wr(&self) -> usize {
        let cap = ringn();
        (cap - unsafe { r32(S4 + 0x04) } as usize % (cap + 1)) % cap
    }

    /// HISR TCIF4 (the raw ring has wrapped, while the stream runs).
    pub(super) fn raw_tc(&self) -> bool {
        (unsafe { r32(DMA1 + 0x04) } & (1 << 5)) != 0
    }

    #[inline(never)] // size
    pub(super) fn start(&mut self) {
        let fs = tbr(self.s.tb).0;
        let (_, psc, arr, ccr4) = *HW.iter().find(|h| h.0 == fs).unwrap_or(&HW[1]);
        // Slow rates: the DMA fills the staging ring, the polls pack it.
        let pk = fs <= PK_FS;
        // The memory of this record (recmem.rs): a STOP's capture, Single
        // and DIGitize take all that is free, from FAST_FS down packed while
        // it comes (scope_fast.rs).
        let long = self.one_shot || self.s.mode == TrigMode::Single;
        let fast = self.take_mem(pk, long, fs);
        SHORT_RING.store(0, core::sync::atomic::Ordering::Relaxed);
        *rg() = Ring { pk, raw: !pk && !fast, fast, rd: 0, t: 0, off: 0, cap: if fast { scope_fast::size(capn(), fs).1 } else { 0 }, wrap: false };
        if pk {
            // Coded blocks for the long captures only (Single / DIGitize,
            // roll): the running frames' records fit the packed ring, and
            // its plain views cost no decoding (cring.rs).
            crate::cring::fit(rbn() as u32);
            crate::cring::reset(self.long_rec());
        }
        // Linear: Single / DIGitize take the record rec_split waits for.
        let (p, q) = self.rec_split();
        self.rec = lin_len(fs).max(p + q);
        let buf = recmem::at(if pk { stg0() } else { 0 }) as u32;
        let k_lin = crate::dlog::scope_stale_head(fs);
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
            w32(TIM8 + 0x08, 0);
            w32(TIM1, 0);
            w32(TIM1 + 0x04, 0);
            w32(TIM1 + 0x28, psc);
            w32(TIM1 + 0x2C, arr);
            w32(TIM1 + 0x40, ccr4);
            w32(TIM1 + 0x1C, 6 << 12);
            w32(TIM1 + 0x20, 1 << 12);
            w32(TIM1 + 0x44, 1 << 15);
            w32(TIM1 + 0x0C, 1 << 12);
            // Above 50 MS/s: the ADC's clock and its read as adcscan.rs found.
            let over = fs > 50_000_000;
            let fifo = over && adcscan::timing().fifo;
            if over {
                adcscan::clocks(arr + 1, adcscan::timing());
            }
            w32(S4 + 0x14, if fifo { adcscan::FCR_FIFO } else { adcscan::FCR_DIRECT });
            w32(TIM1 + 0x14, 1);
            let src = if fs >= 50_000_000 {
                w32(TIM8 + 0x0C, 0);
                GPIOB_IDR
            } else {
                w32(TIM8 + 0x0C, 1 << 10);
                w32(S3 + 0x08, GPIOB_IDR);
                w32(S3 + 0x0C, core::ptr::addr_of!(LATCH) as u32);
                w32(S3 + 0x04, 2);
                w32(S3, (7 << 25) | (3 << 16) | (1 << 13) | (1 << 11) | (1 << 8) | 1);
                core::ptr::addr_of!(LATCH) as u32
            };
            w32(S4 + 0x08, src);
            // Roll from 200 ms/div (TB_ROLL) when Roll is on, except in Single,
            // which captures a full linear record like the stock Single mode.
            self.rolling = self.roll_ok();
            if self.rolling {
                // The roll columns (pk_drain): a screen's samples each.
                let w = wv();
                (w.per, w.racc, w.rn) = (((self.screen / COLS).max(1)) as u32, (u16::MAX, 0), 0);
                (*core::ptr::addr_of_mut!(ROLL_COLS)).fill((u16::MAX, u16::MAX));
            }
            // BUF is about to be overwritten: the previous stored record is gone
            // until this acquisition completes (or is snapshotted in stop()).
            self.stored_valid = false;
            // Comparator trigger: circular record over CAP, frozen in hardware
            // `hw_post` samples after the edge (hwtrig.rs), trimmed to `rec`.
            // Roll never triggers.
            // Pulse / runt (software, trigsoft.rs): one complete linear
            // record per frame.
            // GEN: the trigger is computed (edge only); the GEN trace needs
            // every record's phase, which a comparator stop does not give.
            let gen = self.gen_src() || self.gen_trace;
            let soft = self.s.ttype != 0 && !self.gen_src() && !self.ch2_src();
            let hw = self.hw.available() && !self.rolling && !soft && !gen && !self.ch2_on && !self.fcnt.want;
            // Software trigger at low rates: circular record searched while
            // it is written (stream_poll).
            let stream = !self.rolling && !hw && !soft && fs <= STREAM_FS;
            // A running comparator record: a ring of the screen, the search
            // window and slack for a late edge (`SHORT_RING`).
            if hw && !pk && !self.long_rec() && !self.one_shot && !self.stop_req && !self.dpo_eff() {
                let n = self.screen + WIN + 64;
                let r = (n + 1024 + 3) & !3;
                if r < capn() && !fast {
                    SHORT_RING.store(r, core::sync::atomic::Ordering::Relaxed);
                    self.rec = n;
                }
            }
            // A raw linear record starts k_lin samples early in DMA.pre: the
            // ADC's stale output (dlog::scope_stale_head) is not recorded,
            // the record's sample 0 is TIM1 period k_lin. The rings (and the
            // staging ring at <= PK_FS, sample 0 read >= 40 us after the
            // start) keep every sample.
            // (Packed on the way: dropped by `finish`.)
            let ring = pk || self.rolling || hw || stream;
            self.lin_pre = if ring || fast { 0 } else { k_lin };
            let (buf, len, circ) = if pk {
                (buf, STG as u32, 1 << 8)
            } else if fast {
                if !ring {
                    self.rec = self.rec / packring::BLK * packring::BLK;
                }
                // Half / full interrupts.
                let (a, n) = self.fast_arm(fs, if ring { u64::MAX } else { self.rec as u64 });
                (a, n, 1 << 8 | 1 << 4 | 1 << 3)
            } else if ring {
                (buf, ringn() as u32, 1 << 8)
            } else {
                // (The DMA counts to 65 535.)
                self.rec = self.rec.min(65_532 - PRE) & !1;
                (buf, (self.rec + self.lin_pre) as u32, 0)
            };
            w32(S4 + 0x0C, buf - 2 * self.lin_pre as u32);
            self.roll_written = 0;
            self.roll_last_wr = 0;
            self.stream = stream;
            self.st_scan = 0;
            self.st_idx = 0;
            self.st_armed = false;
            self.st_found = None;
            w32(S4 + 0x04, len);
            w32(S4, (if fifo { adcscan::CR_FIFO } else { adcscan::CR_DIRECT }) | circ | 1);
            if hw {
                let code = self.trig_code() as f32;
                self.hw.prepare(psc, arr, self.hw_post() as u32, code, self.s.rising);
            }
            self.hw_mode = hw;
            self.rec_base = 0;
            // (Above 50 MS/s TIM1's enable starts it.)
            w32(TIM8, !over as u32);
            // The generator's time at the TIM1 start: sample n is taken at
            // CC4 of TIM1 period n + lin_pre, (ccr4 + (n + lin_pre) (arr + 1))
            // (psc + 1) ticks later (both timers on the 200 MHz clock). An interrupt
            // between the reading and the start: no phase for this record.
            let g = if gen && !self.wave { crate::gen::now() } else { None };
            w32(TIM1, 1);
            let d_en = r32(DWT_CYCCNT);
            if fast {
                self.fast_go();
            }
            self.t_step = ((psc + 1) * (arr + 1)) as f32;
            let c0 = ccr4 + self.lin_pre as u32 * (arr + 1);
            self.t_s0 = (!hw).then(|| d_en.wrapping_add(c0 * (psc + 1)));
            self.gsync = g.and_then(|(gt, d)| {
                let dt = d_en.wrapping_sub(d);
                let (t, shape) = crate::gen::running()?;
                let (q, k) = crate::gen::loop_ticks(&t);
                let ps = psc as f64 + 1.0;
                let t0 = gt as f64 + dt as f64 + c0 as f64 * ps - gen_lag() as f64;
                let sy = crate::gen::Sync { t0: crate::gen::wrap(t0, q as f64), s: ps * (arr as f64 + 1.0), q: q as f64, k: k as f64, shape };
                (dt < 400).then_some((sy, crate::gen::epoch()))
            });
        }
        self.busy = true;
    }

    /// Samples before / after the trigger point an acquisition waits for:
    /// the screen's (hw_split), or in Single / DIGitize the record's, split
    /// at the trigger position: the whole ring above PK_FS; from
    /// 100 ms/div (packed / coded ring) `lin_len` (26 624 samples), at least
    /// the screen, so a Single takes as long as a running frame (1.1 s at
    /// 100 ms/div), as before the record grew.
    pub(super) fn rec_split(&self) -> (usize, usize) {
        let (pre, post) = self.hw_split();
        if self.s.mode != TrigMode::Single && !self.one_shot {
            return (pre, post);
        }
        let fs = self.sample_rate() as usize;
        // The coded ring (edge trigger: a circular record) holds up to
        // cring::NB blocks of a compressible signal, PCAP samples of any:
        // the post part fits in PCAP with the screen's pre part, so the
        // trigger point stays in.
        let ring = rg().pk && self.s.ttype == 0;
        let top = if ring { (crate::cring::NB - 2) * crate::cring::BLK as usize } else { self.cap() - 64 - WIN };
        // A STOP's capture (stop_req): the screen + 0.5 s (its deadline
        // gives 0.5 s more to the trigger: poll_frame).
        // Single / DIGitize at 50 ms/div: the stock's length (1.3 s; the
        // whole ring would take 2).
        let lim = if self.stop_req {
            self.screen + fs / 2
        } else if fs <= PK_FS as usize {
            lin_len(fs as u32)
        } else {
            fs.max(65_520)
        };
        let n = top.min(lim).max(self.screen);
        let p = n * self.s.hpos.clamp(0, COLS as i32) as usize / COLS;
        let q = if ring { (n - p).min(pcap() - 64 - WIN - pre) } else { n - p };
        (p.max(pre), q.max(post))
    }

    /// DWT count of the stored record's BUF[0] and DWT cycles per sample
    /// (the DMM CH2's alignment); None without a stored record, or for a
    /// comparator record (its stop instant is not known) or the wave view.
    pub fn rec_time(&self) -> Option<(u32, f32)> {
        if self.stored_valid && !self.wave { self.stored_t0.map(|t| (t, self.t_step)) } else { None }
    }

    /// Roll (live): DWT count at the end of the newest column and DWT
    /// cycles per column of the last roll frame.
    pub fn roll_time(&self) -> Option<(u32, f32)> {
        if !self.rolling || self.wave {
            return None;
        }
        let t = self.t_s0?;
        let per = (self.screen / COLS).max(1) as f32;
        Some((t.wrapping_add((self.roll_written as f64 * self.t_step as f64) as u64 as u32), per * self.t_step))
    }

    /// Screen samples left / right of the trigger point (hpos column).
    #[inline(never)] // size
    pub(super) fn hw_split(&self) -> (usize, usize) {
        let pre = self.screen * self.s.hpos.clamp(0, COLS as i32) as usize / COLS;
        (pre, self.screen - pre)
    }

    /// Comparator record: post-trigger samples, counted in hardware from the
    /// PA15 edge (TIM2 CCR2). As the stock (post = len - pre - trig_delay,
    /// `scope_gen_ui_v2_6.h` "Pre-trigger part"): arming waits for the
    /// pre-trigger part (`pre_for` of rec_split's pre part), so a post count
    /// of `rec - pre_for` makes every triggered record `rec` samples long
    /// (the software linear record's length, `lin_len`, or a Single /
    /// DIGitize's rec_split record) with the edge `pre_for` samples from its
    /// start; never less than `post_for` of rec_split's post part. Before,
    /// the post count was only the screen part right of the trigger plus
    /// the search slack (`post_for`), and the record was what had been
    /// written by the stop: 25.8 K at slow rates, 26..37 K at 1 ms/div
    /// (device 2026-10-31).
    pub(super) fn hw_post(&self) -> usize {
        let (pre, post) = self.rec_split();
        hwtrig::post_rec(self.rec, pre, post, WIN) as usize
    }

    /// Keep the newest samples of a comparator record's span (first slot,
    /// count) up to its designed length, `pre_for` + `hw_post` (= `rec`
    /// while running; a Single / DIGitize / STOP capture whose post part is
    /// `post_for`'s floor is `rec` + 832); more were written when a late
    /// edge wrapped the ring. A coded-ring STOP capture keeps all of it.
    pub(super) fn hw_trim(&self, (off, len): (usize, usize)) -> (usize, usize) {
        if rg().pk && self.stop_req {
            return (off, len);
        }
        let n = (hwtrig::pre_for(self.rec_split().0, WIN) + self.hw_post()).min(len);
        let off = if rg().pk { off + (len - n) } else { (off + (len - n)) % self.cap() };
        (off, n)
    }

    /// A short comparator record (`SHORT_RING`) in flight.
    pub(super) fn short() -> bool {
        SHORT_RING.load(core::sync::atomic::Ordering::Relaxed) != 0
    }

    /// A short comparator record: arm as soon as its pre-trigger part is in
    /// and wait for the stop, at most HW_SPIN (a slower signal: the next
    /// polls, as before).
    #[inline(never)]
    pub(super) fn hw_spin(&mut self) {
        let pre = hwtrig::pre_for(self.rec_split().0, WIN);
        let t0 = unsafe { r32(DWT_CYCCNT) };
        loop {
            match self.hw.status() {
                Status::Prepared => {
                    if self.raw_tc() || self.raw_wr() >= pre {
                        self.hw.arm();
                    }
                }
                Status::Armed | Status::Fired => {}
                Status::Done | Status::Off => return,
            }
            if unsafe { r32(DWT_CYCCNT) }.wrapping_sub(t0) > HW_SPIN {
                return;
            }
        }
    }

    /// Hardware-trigger acquisition in flight: arm after the pre-trigger part,
    /// then wait for TIM2 to gate TIM1 off (Done) or for the Auto timeout.
    pub(super) fn hw_poll(&mut self, now: u64) -> Option<Frame<'static>> {
        if Self::short() {
            self.hw_spin();
        }
        let Some((wr, wrapped)) = self.pos(now) else {
            self.halt();
            return None;
        };
        let st = self.hw.status();
        // Health: nothing written 100 ms after the start means the TIM1 gate
        // is stuck: give up on the comparator for good (a hardware fault, not
        // a signal condition; DBG:HWTRIG:ENABLE 1 retries), the software
        // path restarts.
        if wr == 0 && !wrapped && now >= self.hw_t0 + 100 {
            self.halt();
            self.hw.set_enabled(false);
            return None;
        }
        let (pre, post) = self.hw_split();
        match st {
            Status::Off => None,
            Status::Prepared => {
                if wrapped || wr >= hwtrig::pre_for(self.rec_split().0, WIN) {
                    self.hw.arm();
                }
                None
            }
            Status::Armed | Status::Fired => {
                // Timeout without an edge (Auto: the stock timeout; Normal /
                // Single: the same period, as a comparator health check): stop
                // and look for a crossing in software. One found while the
                // comparator stayed quiet is a miss (no comparator on this
                // board, or the level map is off); three in a row hand the
                // scope back to the software trigger (hwtrig::note_miss).
                // A STOP's capture (stop_req) at its deadline: also with the
                // post part still running (Fired), the trigger kept if a
                // screen around it is in. Else the timeout waits for a whole
                // record (`rec` samples, as a triggered one).
                let need = if self.stop_req { self.screen } else { self.rec };
                if (st != Status::Armed && !self.stop_req) || now < self.deadline || !(wrapped || wr >= need) {
                    return None;
                }
                // Re-read after the stop: the DMA was still running above.
                let span = self.halt_span(now);
                let (off, len) = self.hw_trim(span);
                if len < self.screen {
                    self.stored_valid = false;
                    return None;
                }
                self.snapshot_mark(off, len, len - self.screen / 2, None, false, HEAD_HW);
                let data = self.rec_view();
                let found = if len - post > pre { self.find_trigger(data.sub(pre, len - post)).map(|i| i + pre) } else { None };
                if found.is_some() && st == Status::Armed {
                    self.hw.note_miss();
                }
                let start = match found {
                    Some(t) => t - pre,
                    // Auto: the newest screen, untriggered (stock TIM5 UIF
                    // "record done without trigger").
                    None if self.untrig_ok() => len - self.screen,
                    None => {
                        self.stored_valid = false;
                        return None;
                    }
                };
                self.stored_trig = found;
                self.stored_anchor = start + pre;
                self.emit(start, found)
            }
            Status::Done => {
                let span = self.halt_span(now);
                let (off, len) = self.hw_trim(span);
                let post_n = self.hw_post();
                if len < self.screen + WIN || len < post_n + pre {
                    // Cannot happen after `arm` (pre + post samples written),
                    // kept as a guard against a stale TCIF (and a packed
                    // staging overrun).
                    self.stored_valid = false;
                    return None;
                }
                // Hardware estimate: the edge is post_n samples before the
                // newest sample; the stock software search refines it.
                let th = len - post_n;
                let lo = th.saturating_sub(WIN / 2).max(pre);
                let hi = (th + WIN / 2).min(len - post);
                self.snapshot_mark(off, len, th, None, false, HEAD_HW);
                let data = self.rec_view();
                // The crossing nearest the estimate: at slow rates the window
                // spans several periods, and the first crossing in it was a
                // period early (device: delta -250 samples at 100 ms/div).
                let found = if lo < hi { self.find_trigger_near(data.sub(lo, hi), th - lo).map(|i| i + lo) } else { None };
                let t = match found {
                    Some(t) => {
                        self.hw.note_hit(t as i32 - th as i32);
                        t
                    }
                    None => {
                        // Fired, but no crossing near the estimate: the map
                        // is off. Auto shows the frame at the estimate;
                        // Normal / Single wait for the next one.
                        self.hw.note_miss();
                        if !self.untrig_ok() {
                            self.stored_valid = false;
                            return None;
                        }
                        th.clamp(pre, len - post)
                    }
                };
                self.stored_trig = found;
                self.stored_anchor = t;
                self.emit(t - pre, found)
            }
        }
    }

    /// Wire-free comparator calibration (hwtrig::calibrate) at range 6 / DC
    /// with the scope's own offset points; the current settings are restored
    /// (acquisition restarts from poll). Needs PC4 on and nothing on the MCX.
    #[inline(never)] // SCPI calibration (region B: link-native.x)
    pub fn hw_calibrate(&mut self, now: u64, clk: &mut crate::clock::Clock) -> Result<hwtrig::CalResult, hwtrig::CalError> {
        if !self.powered {
            return Err(hwtrig::CalError::NoComparator);
        }
        let saved = self.s;
        let mut s = saved;
        s.range = 6;
        s.ac = false;
        self.apply(s, now);
        // Relay settle (PC13 changes when coming from r0..4) + rail.
        clk.delay_ms(250);
        let r = self.hw.calibrate(6, None);
        self.apply(saved, now);
        r
    }
}
