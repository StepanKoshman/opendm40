//! OCOMP: offset-compensated ohms (owner 2026-12-18, after the Keithley
//! 2001 "OCOMP"; firmware/docs/ocomp.md). A voltage in series with Rx (the
//! thermo-EMF of the leads, a thermocouple in the loop, the input path's
//! own offset) reads as e / I extra ohms. The stock ohm row is run at two
//! source levels: its own SFUVR tap (A, the row's test current) and AGNDP0
//! (B, a few % of it), each an ordinary ratiometric conversion, calibrated
//! as R_X = (I_X · Rx + e) / I_X. With rho = I_B / I_A:
//!
//!   R_A = Rx + e / I_A,  R_B = Rx + e / I_B
//!   Rx  = (R_A - rho · R_B) / (1 - rho)
//!
//! so the effective code (c_A - rho · c_B) / (1 - rho) goes through the
//! normal ohm conversion (gain, offset, range logic, null).
//!
//! rho: the same input converted against a fixed reference (PB6 - AGND,
//! 1.25 V) at both taps gives v_X = H · (I_X · Rx + e) (H: any gain; the
//! input's offsets are the same as in the ratiometric conversions, so they
//! count in e), and v_X / c_X = (H / G) · I_X, so
//!
//!   rho = (v_B / v_A) · (c_A / c_B)
//!
//! whatever e, the gains and what the ratiometric reference node really is.
//! (The first build took rho from the drops across Rref, FB - RLU: on the
//! device, a K thermocouple warmed in the hand, that over-corrected 4.4
//! times, so the drop's ratio is not the ratio of the currents the
//! ratiometric conversions see.) Measured once the first pair is in, then
//! every `RHO_EVERY` pairs; an error in it only scales the correction.
//!
//! No relay: the mV row (zero current) would need the V/ohm relay on every
//! switch (Dmm::write_config `pa`).
//!
//! Pure part (no chip access): the phase plan and the arithmetic. The Dmm
//! glue (dmm.rs `oc_step`) reads the row's registers once, writes the ones
//! `step` returns and feeds the effective code to `poll_ohm`.

/// SFUVR code of the B phase's tap (dbgsrc::VREF_NAMES): AGNDP0.
pub const TAP_B: u8 = 7;
/// Conversions dropped after each phase switch (the tap / reference change).
pub const SKIP: u8 = 1;
/// A / B pairs between two rho measurements.
pub const RHO_EVERY: u8 = 8;
/// R28 of the rho phases: AD1 reference PB6 - AGND (dbgsrc REF_N).
const R28_N: u8 = 0x31;
/// A code this close to full scale is clipped: no compensation (OL).
const CLIP: i32 = 8_137_000;
/// The smallest |code| rho is taken from (0.01 % of full scale; below it,
/// as with shorted leads and no series voltage, rho keeps its value).
const RHO_MIN: i32 = 840;

pub const PH_A: u8 = 0;
pub const PH_B: u8 = 1;
/// The fixed-reference conversions at tap A / B (rho).
pub const PH_VA: u8 = 2;
pub const PH_VB: u8 = 3;

#[derive(Clone, Copy)]
pub struct Ocomp {
    /// Phase of the coming conversions (PH_*).
    pub ph: u8,
    /// Conversions seen in this phase.
    n: u8,
    /// The row's R23, R24, R28, R31 as the chip has them; R23 = 0: not
    /// read yet (`fresh`; the ohm rows' R23 has ENAD1, bit 7, set).
    regs: [u8; 4],
    /// The last pair's ratiometric codes, the fixed-reference code at A.
    pub ca: i32,
    pub cb: i32,
    pub va: i32,
    /// The last fixed-reference code at B, and the dropped conversion of
    /// each phase (A, B, VA, VB), for `RES:OCOM? DIAG`.
    pub vb: i32,
    pub sk: [i32; 4],
    pairs: u8,
    /// I_B / I_A; NaN until measured.
    pub rho: f32,
}

impl Ocomp {
    pub const NEW: Ocomp = Ocomp { ph: PH_A, n: 0, regs: [0; 4], ca: 0, cb: 0, va: 0, vb: 0, sk: [0; 4], pairs: 0, rho: f32::NAN };

    /// The row was (re)written (Dmm::write_config): start over.
    #[inline(always)]
    pub fn restart(&mut self) {
        self.regs[0] = 0;
    }

    /// Not started since the last row write.
    #[inline(always)]
    pub fn fresh(&self) -> bool {
        self.regs[0] == 0
    }

    /// Start on the row whose R23 / R24 / R28 / R31 are `regs` (A as
    /// written; this conversion is the first one, dropped).
    pub fn begin(&mut self, regs: [u8; 4]) {
        *self = Ocomp::NEW;
        self.regs = regs;
        self.n = 1;
    }

    /// R23, R24, R28, R31 of phase `ph` (R23 as the row has it: the caller
    /// writes it with ENAD1 off first, the others, then it).
    pub fn regs_of(&self, ph: u8) -> [u8; 4] {
        let [r23, r24, r28, r31] = self.regs;
        let tap_b = (r31 & 0xF0) | TAP_B;
        match ph {
            PH_A => [r23, r24, r28, r31],
            PH_B => [r23, r24, r28, tap_b],
            PH_VA => [r23, r24, R28_N, r31],
            _ => [r23, r24, R28_N, tap_b],
        }
    }

    fn enter(&mut self, ph: u8) -> [u8; 4] {
        self.ph = ph;
        self.n = 0;
        self.regs_of(ph)
    }

    /// One AD1 result. `.0`: the registers to write (a phase ended);
    /// `.1`: the effective code when an A / B pair (with rho) is complete.
    pub fn step(&mut self, code: i32) -> (Option<[u8; 4]>, Option<i32>) {
        self.n = self.n.saturating_add(1);
        if self.n <= SKIP {
            self.sk[self.ph as usize & 3] = code;
            return (None, None);
        }
        match self.ph {
            PH_A => {
                self.ca = code;
                (Some(self.enter(PH_B)), None)
            }
            PH_B => {
                self.cb = code;
                self.pairs += 1;
                if self.pairs >= RHO_EVERY || !self.rho.is_finite() {
                    self.pairs = 0;
                    // No rho yet: this pair's reading waits for it.
                    let out = if self.rho.is_finite() { Some(self.eff(self.ca, code)) } else { None };
                    (Some(self.enter(PH_VA)), out)
                } else {
                    (Some(self.enter(PH_A)), Some(self.eff(self.ca, code)))
                }
            }
            PH_VA => {
                self.va = code;
                (Some(self.enter(PH_VB)), None)
            }
            _ => {
                self.vb = code;
                let first = !self.rho.is_finite();
                if let Some(r) = rho_of(self.ca, self.cb, self.va, code) {
                    self.rho = r;
                }
                let out = if first { Some(self.eff(self.ca, self.cb)) } else { None };
                (Some(self.enter(PH_A)), out)
            }
        }
    }

    /// The compensated code of a pair; the A code itself when either is
    /// clipped (OL: open leads, above the range) or rho is not known.
    pub fn eff(&self, ca: i32, cb: i32) -> i32 {
        let r = self.rho;
        if ca.abs() >= CLIP || cb.abs() >= CLIP || !r.is_finite() {
            return ca;
        }
        ((ca as f32 - r * cb as f32) / (1.0 - r)) as i32
    }
}

/// rho = (v_B / v_A) · (c_A / c_B), or None when a code is too small or
/// clipped or the result is outside 0..0.6. (No closures here or in
/// `step`: their generic instances would land in region B.)
pub fn rho_of(ca: i32, cb: i32, va: i32, vb: i32) -> Option<f32> {
    if !(usable(ca) && usable(cb) && usable(va) && usable(vb)) {
        return None;
    }
    let r = (vb as f32 / va as f32) * (ca as f32 / cb as f32);
    if r > 0.0 && r < 0.6 { Some(r) } else { None }
}

/// A code rho may be taken from (`RHO_MIN` .. `CLIP`).
fn usable(c: i32) -> bool {
    let a = c.unsigned_abs();
    a >= RHO_MIN as u32 && a < CLIP as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: [u8; 4] = [0x83, 0x35, 0x00, 0xD2];
    const B: [u8; 4] = [0x83, 0x35, 0x00, 0xD7];

    /// Ratiometric and fixed-reference codes of Rx with a series voltage e
    /// at currents I_A = 1, I_B = rho (G, H: the conversions' gains).
    fn codes(rx: f32, e: f32, rho: f32) -> (i32, i32, i32, i32) {
        let (g, h) = (8000.0f32, 30_000.0f32);
        let c = |i: f32| (g * (i * rx + e) / i) as i32;
        let v = |i: f32| (h * (i * rx + e)) as i32;
        (c(1.0), c(rho), v(1.0), v(rho))
    }

    #[test]
    fn plan_pair_then_rho_then_pairs() {
        let (ca, cb, va, vb) = codes(114.5, 0.0, 0.009);
        let mut o = Ocomp::NEW;
        assert!(o.fresh());
        o.begin(ROW);
        assert!(!o.fresh());
        // The conversion `begin` came with was the dropped one: A now.
        assert_eq!(o.step(ca), (Some(B), None));
        assert_eq!(o.step(1), (None, None));
        // No rho yet: no reading, the fixed-reference phases.
        assert_eq!(o.step(cb), (Some([0x83, 0x35, 0x31, 0xD2]), None));
        o.step(0);
        assert_eq!(o.step(va), (Some([0x83, 0x35, 0x31, 0xD7]), None));
        o.step(0);
        // rho, and the waiting pair's reading.
        let (w, out) = o.step(vb);
        assert_eq!(w, Some(ROW));
        assert!((o.rho - 0.009).abs() < 1e-4, "{}", o.rho);
        assert!((out.unwrap() - ca).abs() <= 2);
        // Then pairs, each a reading; RHO_EVERY pairs later rho again.
        for k in 1..=RHO_EVERY {
            o.step(0);
            o.step(ca);
            o.step(0);
            let (w, out) = o.step(cb);
            assert!(out.is_some());
            assert_eq!(w.unwrap()[2], if k == RHO_EVERY { 0x31 } else { 0x00 });
        }
        assert_eq!(o.ph, PH_VA);
    }

    #[test]
    fn series_voltage_cancels_whatever_the_currents() {
        let rx = 114.5f32;
        for rho_true in [0.009f32, 0.038, 0.3] {
            for e in [-1.2f32 * rho_true * 0.5, 0.0, 0.02, 0.5] {
                let (ca, cb, va, vb) = codes(rx, e, rho_true);
                let r = rho_of(ca, cb, va, vb).unwrap();
                assert!((r - rho_true).abs() < 2e-3 * rho_true + 1e-5, "rho {rho_true} e {e}: {r}");
                let mut o = Ocomp::NEW;
                o.rho = r;
                let got = o.eff(ca, cb) as f32 / 8000.0;
                assert!((got - rx).abs() < 0.02, "rho {rho_true} e {e}: {got}");
            }
        }
    }

    #[test]
    fn no_compensation_when_clipped_or_rho_unknown() {
        let mut o = Ocomp::NEW;
        assert_eq!(o.eff(1000, 3000), 1000);
        o.rho = 0.04;
        assert_eq!(o.eff(8_300_000, 100), 8_300_000);
        assert_eq!(o.eff(-1000, -8_300_000), -1000);
        // Shorted leads, no series voltage: no rho from that.
        assert_eq!(rho_of(10, 12, 5, 7), None);
        assert_eq!(rho_of(8_300_000, 8_300_000, 2_000_000, 100_000), None);
    }

    #[test]
    fn open_leads_leave_rho_unknown_and_retry() {
        let mut o = Ocomp::NEW;
        o.begin([0x83, 0x3D, 0x00, 0xD5]);
        // SDIO (R24 bit 3) and the variant tap's high nibble kept.
        assert_eq!(o.regs_of(PH_B), [0x83, 0x3D, 0x00, 0xD7]);
        assert_eq!(o.regs_of(PH_VB), [0x83, 0x3D, 0x31, 0xD7]);
        o.step(8_300_000);
        o.step(0);
        assert_eq!(o.step(8_300_000).1, None);
        o.step(0);
        o.step(8_300_000);
        o.step(0);
        // Clipped: no rho; the reading (A's code) still comes, OL.
        assert_eq!(o.step(8_300_000).1, Some(8_300_000));
        assert!(!o.rho.is_finite());
        o.step(0);
        o.step(8_300_000);
        o.step(0);
        o.step(8_300_000);
        // rho still unknown: the fixed-reference phases again right away.
        assert_eq!(o.ph, PH_VA);
    }
}
