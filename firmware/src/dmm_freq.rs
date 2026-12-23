//! Frequency, duty and the frequency secondary (dmm.rs `Dmm`).

use crate::num::F32Ops;
use super::*;

impl Dmm {
    /// Read the counter and restart it with `src` (the stock's blind read:
    /// capacitance, AC+DC).
    pub(super) fn read_counters(&mut self, src: u8) -> (f32, f32) {
        let mut b = [0u8; 9];
        hy::read(0x15, &mut b);
        self.diag_ctr = self.diag_ctr.saturating_add(1);
        ctr_restart(src);
        counter_vals(u24(&b[0..3]), u24(&b[3..6]), u24(&b[6..9]))
    }

    /// A counter check (`gate_check`) at most every FREQ_RECHECK_MS from
    /// FREQ_CHECK_MS after the restart: None while the gate runs; at its end
    /// or timeout the counts (f kHz, duty %, its SYSCLK ticks, the check:
    /// `Gate::Done` = a whole gate) and a restart with `src`.
    ///
    /// `hf_t`: a gate still open at a check had no input edges since its
    /// first 53.3 ms (any edge after the CTA overflow ends it), so nothing
    /// above the AC bandwidth up to the check; a gate given up the same up
    /// to its end. A whole gate's result holds from the gate's start only
    /// (it may have ended long before the check).
    #[inline(never)]
    pub(super) fn freq_gate(&mut self, now: u64, src: u8) -> Option<(f32, f32, u32, Gate)> {
        if now < self.freq.next {
            return None;
        }
        let mut b = [0u8; 9];
        hy::read(0x15, &mut b);
        let (ctc, ctb, cta) = (u24(&b[0..3]), u24(&b[3..6]), u24(&b[6..9]));
        // CTA again: standing still = the counter stopped (a running CTA
        // moves every 0.2 us; this read takes tens of us).
        let mut a = [0u8; 3];
        hy::read(0x1B, &mut a);
        let el = (now as u32).wrapping_sub(self.freq.t0);
        let g = gate_check(ctc, ctb, cta, u24(&a), el, self.freq.f_khz);
        self.freq.hf_ok = true;
        if g == Gate::Wait {
            self.freq.hf_t = now as u32;
            self.freq.next = now + FREQ_RECHECK_MS;
            return None;
        }
        self.freq.hf_t = if g == Gate::Done { self.freq.t0 } else { now as u32 };
        self.diag_ctr = self.diag_ctr.saturating_add(1);
        ctr_restart(src);
        self.freq.t0 = now as u32;
        self.freq.next = now + FREQ_CHECK_MS;
        let (f, d) = counter_vals(ctc, ctb, cta);
        Some((f, d, cta.wrapping_add(0x40000) & 0xFF_FFFF, g))
    }

    /// The first counter access after a row write (`Freq::fresh`): the gate
    /// so far spans the switch and the settle, so it is only restarted
    /// (with `src`); the first result is the gate from now, 350 ms later.
    /// True = it did (no result this time).
    pub(super) fn freq_restart_fresh(&mut self, now: u64, src: u8) -> bool {
        if !self.freq.fresh {
            return false;
        }
        self.freq.fresh = false;
        ctr_restart(src);
        self.freq.t0 = now as u32;
        self.freq.next = now + FREQ_CHECK_MS;
        true
    }

    pub(super) fn freq_range(&mut self) {
        self.freq.range = freq_range_for(self.freq.f_khz, self.factor() * self.over(), self.freq.range);
    }

    /// AC V with the DC? alternation, after a harvest: a V-tap window just
    /// ended -> the DC? condition; then AD1 to the next window's input with
    /// the hold off, back on ~3 ms later (`pkh_due`: one 1.6 ms conversion
    /// of mixed inputs passes unheld).
    pub(super) fn dc_hint_window(&mut self, now: u64) {
        if let Some((mn, mx)) = self.sent.pk_v.take() {
            // The V tap of AC V r0 / r1 is DC V r1's (K 100), r2 / r3 their
            // own; AD1<23:5> at IG 3.6 against 1.25 V.
            let r = self.range.clamp(0, 3) as usize;
            let k = K_ACV[r.max(1)];
            let vdc = (mn as f32 + mx as f32) * 0.5 * 32.0 * 1.25 / (3.6 * AD1_DIV) * k;
            let fs = (self.factor() * DEC4[r]).fmin(1000.0);
            // (not with a counter frequency above the AC bandwidth: the AC
            // reading then misses the AC part, sentinel V_HF_KHZ)
            let on = vdc.abs() > sentinel::DC_HINT_V.fmax(0.02 * fs)
                && self.f_ac < sentinel::DC_HINT_AC * vdc.abs()
                && !(self.freq.f_khz > sentinel::V_HF_KHZ);
            self.sent.dc_hint(now, on);
        }
        hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
        hy::write(0x24, &[if self.sent.alt_v { sentinel::R24_SENSE_PB5 } else { sentinel::R24_PB1_PB3 }]);
        self.pkh_due = now + 3;
    }

    /// The peak-hold sentinel is harvested in `poll` (no AC result carries
    /// it): frequency (AD1 peak) and the AD2 kinds.
    pub(super) fn peak_in_poll(&self) -> bool {
        self.sent.kind == Kind::Ad2A || (self.sent.kind == Kind::PeakA && self.mode == 14)
    }

    /// FUN_08013450 as the secondary readout in V/A modes, every 350 ms.
    /// Outside AC+DC it waits for the gate's end as the Hz function
    /// (`freq_gate`): low frequencies read too; a gate given up reads 0 Hz.
    /// AC+DC keeps the stock's blind 350 ms read and restart (its phases
    /// change the counter's source).
    pub(super) fn freq_secondary(&mut self, now: u64, src: u8) {
        if self.freq_restart_fresh(now, src) || now < self.freq.next {
            return;
        }
        let (f, d) = if self.acdc {
            self.freq.next = now + FREQ_CHECK_MS;
            self.read_counters(src)
        } else {
            match self.freq_gate(now, src) {
                None => return,
                Some((f, d, _, Gate::Done)) => (f, d),
                Some(_) => (0.0, 0.0),
            }
        };
        self.freq.f_khz = f;
        self.freq.duty = d;
        self.freq_range();
    }

    /// Frequency / duty readouts. `aux`: the secondary format of V/A modes.
    pub(super) fn freq_vals(&self, aux: bool) -> (Val, Val) {
        (freq_val(self.freq.f_khz, self.freq.range, aux), Val::new(self.freq.duty, 1, "%"))
    }

    pub(super) fn poll_freq_mode(&mut self, now: u64) -> Option<Reading> {
        if self.freq_restart_fresh(now, 0x08) {
            // The first gate is source 1's (0x08): source 0 (0xf0) counted
            // nothing in its first gates after every Hz entry on the device
            // (d2aff22; 40728b8's clean first readings at 1.37 s were source
            // 1's too). The sources start over.
            self.freq.src_alt = true;
            self.freq.restart_sources();
            return None;
        }
        // The counter's gate ran with the source selected last time; at its
        // end (or timeout) restart it with the other one (0xf0 comparator /
        // 0x08 ENCNTI).
        let i = self.freq.src_alt as usize;
        let next_src = if self.freq.src_alt { 0xF0 } else { 0x08 };
        let (f, d, n, g) = self.freq_gate(now, next_src)?;
        self.freq.src_alt = !self.freq.src_alt;
        match self.freq.take(i, f, d, n, g) {
            // Nothing valid yet: no reading (the display keeps "--", READ?
            // and the statistics wait).
            FreqPick::None => return None,
            FreqPick::NoSignal => {
                self.freq.f_khz = 0.0;
                self.freq.duty = 0.0;
                self.freq.n = 0;
            }
            FreqPick::Src(best) => {
                self.freq.f_khz = self.freq.last[best];
                self.freq.duty = self.freq.lastd[best];
                self.freq.n = self.freq.lastn[best];
            }
        }
        if !self.manual {
            self.freq_range();
        }
        let r = self.freq.range as usize;
        let fs = FREQ_DEC[r] * self.factor();
        let ol = self.freq.f_khz / fs > self.over();
        let (fv, dv) = self.freq_vals(false);
        let fv = fv.with_ext(freq_ext(fv.v, fv.dec, self.freq.n));
        let mut rd = self.reading(if ol { Val::ol(fv.dec, fv.unit) } else { fv }, self.freq.f_khz * 1e3);
        rd.range = r as i8;
        rd.aux2 = Some(dv);
        rd.prov = self.freq.prov;
        Some(rd)
    }
}
