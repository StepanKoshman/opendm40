//! OCOMP: offset-compensated ohms (owner 2026-12-18, after the Keithley
//! 2001 "OCOMP"; firmware/docs/ocomp.md). A voltage in series with Rx (the
//! thermo-EMF of the leads, a thermocouple in the loop, the input path's
//! own offset) reads as e / I extra ohms. The stock ohm row is run at two
//! source levels: its own SFUVR tap (A, the row's test current) and AGNDP0
//! (B, ~0.09 V: ~4 % of it), each an ordinary ratiometric conversion
//! (code ∝ (I·Rx + e) / (I·Rref)). With rho = I_B / I_A:
//!
//!   R_A = Rx + e / I_A,  R_B = Rx + e / I_B
//!   Rx  = (R_A - rho · R_B) / (1 - rho)
//!
//! so the effective code (c_A - rho · c_B) / (1 - rho) goes through the
//! normal ohm conversion (gain, offset, range logic, null). rho is the ratio
//! of the drops across Rref (FB - RLU against VDDA - AGND, the same
//! reference for both), measured first and then every `RHO_EVERY` pairs;
//! an error in it only scales the correction (e / I_A), not Rx.
//!
//! No relay: the mV row (zero current) would need the V/ohm relay on every
//! switch (Dmm::write_config `pa`). Device 2026-12-18 (DBG:SRC, 114.5 ohm in
//! series with a K thermocouple, 600 ohm range): heating the junction
//! moved the DC 60 mV reading from +0.02 to -0.73 mV and the stock ohm
//! reading by about -1 ohm; the two-level estimate of the series voltage
//! moved by -0.73 mV as well. rho = 0.038 (600 ohm, 6 kohm), 0.042
//! (60 kohm) there.
//!
//! Pure part (no chip access): the phase plan and the arithmetic. The Dmm
//! glue (dmm.rs `oc_step`) reads the row's registers once, writes the ones
//! `step` returns and feeds the effective code to `poll_ohm`.

/// SFUVR code of the B phase's tap (dbgsrc::VREF_NAMES): AGNDP0.
pub const TAP_B: u8 = 7;
/// Conversions dropped after each phase switch (the tap / input change).
pub const SKIP: u8 = 1;
/// A / B pairs between two rho measurements.
pub const RHO_EVERY: u8 = 8;
/// R28 of the drop phases: AD1 reference VDDA - AGND (dbgsrc REF_W).
const R28_W: u8 = 0x51;
/// R24 input of the drop phases: FB - RLU (SAD1FP 1, SAD1FN 1).
const FP_FN_DROP: u8 = 0x11;
/// A code this close to full scale is clipped: no compensation (OL).
const CLIP: i32 = 8_137_000;
/// A drop under 1 % of full scale (open leads): no rho from it.
const DROP_MIN: i32 = 83_886;

pub const PH_A: u8 = 0;
pub const PH_B: u8 = 1;
pub const PH_DA: u8 = 2;
pub const PH_DB: u8 = 3;

#[derive(Clone, Copy)]
pub struct Ocomp {
    /// Phase of the coming conversions (PH_*).
    pub ph: u8,
    /// Conversions seen in this phase.
    n: u8,
    /// The row's R23, R24, R28, R31 as the chip has them; R23 = 0: not
    /// read yet (`fresh`; the ohm rows' R23 has ENAD1, bit 7, set).
    regs: [u8; 4],
    ca: i32,
    da: i32,
    pairs: u8,
    /// I_B / I_A; NaN until measured.
    pub rho: f32,
    /// The last pair's codes (A, B), for DBG:OCOMp?.
    pub last: (i32, i32),
}

impl Ocomp {
    pub const NEW: Ocomp = Ocomp { ph: PH_A, n: 0, regs: [0; 4], ca: 0, da: 0, pairs: 0, rho: f32::NAN, last: (0, 0) };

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

    /// Start on the row whose R23 / R24 / R28 / R31 are `regs`: rho first.
    /// Returns the registers to write (`regs_of`).
    pub fn begin(&mut self, regs: [u8; 4]) -> [u8; 4] {
        *self = Ocomp::NEW;
        self.regs = regs;
        self.enter(PH_DA)
    }

    /// R23, R24, R28, R31 of phase `ph` (R23 as the row has it: the caller
    /// writes it with ENAD1 off first, the others, then it).
    pub fn regs_of(&self, ph: u8) -> [u8; 4] {
        let [r23, r24, r28, r31] = self.regs;
        let tap_b = (r31 & 0xF0) | TAP_B;
        match ph {
            PH_A => [r23, r24, r28, r31],
            PH_B => [r23, r24, r28, tap_b],
            // Keep SDIO (R24 bit 3).
            PH_DA => [r23, FP_FN_DROP | (r24 & 0x08), R28_W, r31],
            _ => [r23, FP_FN_DROP | (r24 & 0x08), R28_W, tap_b],
        }
    }

    fn enter(&mut self, ph: u8) -> [u8; 4] {
        self.ph = ph;
        self.n = 0;
        self.regs_of(ph)
    }

    /// One AD1 result. `.0`: the registers to write (a phase ended);
    /// `.1`: the effective code when an A / B pair is complete.
    pub fn step(&mut self, code: i32) -> (Option<[u8; 4]>, Option<i32>) {
        self.n = self.n.saturating_add(1);
        if self.n <= SKIP {
            return (None, None);
        }
        match self.ph {
            PH_A => {
                self.ca = code;
                (Some(self.enter(PH_B)), None)
            }
            PH_B => {
                self.last = (self.ca, code);
                let eff = self.eff(self.ca, code);
                self.pairs += 1;
                let next = if self.pairs >= RHO_EVERY || !self.rho.is_finite() {
                    self.pairs = 0;
                    PH_DA
                } else {
                    PH_A
                };
                (Some(self.enter(next)), Some(eff))
            }
            PH_DA => {
                self.da = code;
                (Some(self.enter(PH_DB)), None)
            }
            _ => {
                if self.da >= DROP_MIN {
                    let r = code as f32 / self.da as f32;
                    if r > 0.0 && r < 0.6 {
                        self.rho = r;
                    }
                }
                (Some(self.enter(PH_A)), None)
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

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: [u8; 4] = [0x83, 0x35, 0x00, 0xD2];

    #[test]
    fn plan_rho_first_then_pairs() {
        let mut o = Ocomp::NEW;
        assert!(o.fresh());
        // rho first: FB - RLU against VDDA - AGND, the row's tap.
        assert_eq!(o.begin(ROW), [0x83, 0x11, 0x51, 0xD2]);
        assert!(!o.fresh());
        assert_eq!(o.step(1), (None, None)); // dropped
        assert_eq!(o.step(4_000_000), (Some([0x83, 0x11, 0x51, 0xD7]), None));
        assert_eq!(o.step(1), (None, None));
        // rho = 0.04, then A on the row as written.
        assert_eq!(o.step(160_000), (Some(ROW), None));
        assert!((o.rho - 0.04).abs() < 1e-6);
        assert_eq!(o.step(1), (None, None));
        assert_eq!(o.step(1_000_000), (Some([0x83, 0x35, 0x00, 0xD7]), None));
        assert_eq!(o.step(1), (None, None));
        // The pair: e / I_A = 0 here (B reads the same ohms), so Rx = A.
        let (w, out) = o.step(1_000_000);
        assert_eq!(w, Some(ROW));
        assert_eq!(out, Some(1_000_000));
        // RHO_EVERY pairs later the drops again.
        for _ in 1..RHO_EVERY {
            o.step(0);
            o.step(1_000_000);
            o.step(0);
            o.step(1_000_000);
        }
        assert_eq!(o.ph, PH_DA);
    }

    #[test]
    fn series_voltage_cancels() {
        // Ratiometric codes: c = S * (Rx + e / I). I_A = 1, I_B = rho.
        let mut o = Ocomp::NEW;
        o.rho = 0.038;
        let (s, rx) = (8000.0f32, 114.5f32);
        for e in [-0.93f32, 0.0, 0.05, 1.2] {
            let ca = (s * (rx + e)) as i32;
            let cb = (s * (rx + e / 0.038)) as i32;
            let r = o.eff(ca, cb) as f32 / s;
            assert!((r - rx).abs() < 0.01, "e {e}: {r}");
        }
    }

    #[test]
    fn no_compensation_when_clipped_or_rho_unknown() {
        let mut o = Ocomp::NEW;
        assert_eq!(o.eff(1000, 3000), 1000);
        o.rho = 0.04;
        assert_eq!(o.eff(8_300_000, 100), 8_300_000);
        assert_eq!(o.eff(-1000, -8_300_000), -1000);
    }

    #[test]
    fn open_leads_leave_rho_unknown_and_retry() {
        let mut o = Ocomp::NEW;
        o.begin([0x83, 0x3D, 0x00, 0xD5]);
        o.step(0);
        o.step(10); // no drop: open leads
        o.step(0);
        o.step(5);
        assert!(!o.rho.is_finite());
        o.step(0);
        o.step(8_300_000);
        // SDIO kept on B; the variant's tap's high nibble kept.
        assert_eq!(o.regs_of(PH_B), [0x83, 0x3D, 0x00, 0xD7]);
        assert_eq!(o.regs_of(PH_DB)[1], 0x19);
        o.step(0);
        let (w, out) = o.step(8_300_000);
        assert_eq!(out, Some(8_300_000));
        // rho still unknown: the drops again right away.
        assert_eq!(o.ph, PH_DA);
        assert!(w.is_some());
    }
}
