//! OCOMP: offset-compensated ohms (owner 2026-12-18, after the Keithley
//! 2001 "OCOMP"; firmware/docs/ocomp.md). A voltage e in series with Rx
//! (the thermo-EMF of the leads, a thermocouple in the loop, the input
//! path's own offset) reads as e / I extra ohms. The ohm row's OP3 tap is
//! switched between its own (A, the test current I_A) and AGNDP0 (B, a few
//! % of it, I_B), no relay. Per reading:
//!
//!   c_A  the stock ratiometric conversion at A (the normal reading's code,
//!        R_A = Rx + e / I_A, against FB - RLU)
//!   v_A, v_B  the same input (the row's R24) against PB6 - AGND (1.25 V)
//!        at A and B: h · (I_X · Rx + e) + z
//!
//! and every `RHO_EVERY` readings (and first):
//!
//!   d_B  FB - RLU (the ratiometric reference's pair) against PB6 - AGND
//!        at B: h · I_B · Rref + z
//!   z    PB3 - PB3 against PB6 - AGND: the fixed-reference zero.
//!
//! With ia = (v_A - z) / c_A = h · I_A · Rref / K (K = 0.9 · 2^23, the
//! ratiometric scale) and rho = I_B / I_A = (d_B - z) / (K · ia):
//!
//!   Rx (as a ratiometric code) = (v_A - v_B) / (ia · (1 - rho))
//!
//! e and z cancel in v_A - v_B. The ratiometric conversion is used at A
//! only: at B its reference is ~36 mV across Rref from a weak source, and on
//! the device (K thermocouple warmed in the fingers) mains pickup through
//! the hand wrecked it (-62 % instead of -14 %) while the fixed-reference
//! ones moved by exactly the thermo-EMF. An error in rho changes Rx by about
//! the same fraction of rho (absolute): d_B and ia are measured.
//! ia comes from the live pair while |c_A| is above 1 % of full scale
//! (`IA_MIN`), else from the last one (shorted leads: Rx ~ 0, where it
//! hardly matters), else none: no compensation.
//!
//! All codes of a reading, d_B and z come from one AD1 OSR (R22): the
//! unchopped early one after a row write (OSR_EARLY, the first 2 s) has
//! its own zero (device: z 1052 codes there, 34 at MED), and a z of the
//! early OSR kept for the next 8 readings read 0.2 % high. An R22 change
//! restarts the reading and measures d_B and z again.
//!
//! Pure part (no chip access): the phase plan and the arithmetic. The Dmm
//! glue (dmm.rs `oc_step`) reads the row's registers once, writes the ones
//! `step` returns and feeds the effective code to `poll_ohm`.

/// SFUVR code of the B tap (dbgsrc::VREF_NAMES): AGNDP0.
pub const TAP_B: u8 = 7;
/// Conversions dropped after each phase switch (AD1 restarts: the first
/// one comes out about half, device 2026-12-18).
pub const SKIP: u8 = 1;
/// Readings between two d_B / z measurements.
pub const RHO_EVERY: u8 = 8;
/// R28 of the fixed-reference phases: PB6 - AGND (dbgsrc REF_N).
const R28_N: u8 = 0x31;
/// R24 inputs (SAD1FP << 4 | SAD1FN; SDIO, bit 3, kept): FB - RLU, PB3 - PB3.
const IN_DROP: u8 = 0x11;
const IN_ZERO: u8 = 0xB5;
/// The ratiometric full-scale ratio: code = 0.9 · Vin / Vref · 2^23.
const K: f32 = 0.9 * 8_388_608.0;
/// A code this close to full scale is clipped: no compensation (OL).
const CLIP: i32 = 8_137_000;
/// |c_A| from which ia is taken from the live pair (1 % of full scale).
const IA_MIN: i32 = 83_886;

pub const PH_A: u8 = 0;
pub const PH_VA: u8 = 1;
pub const PH_VB: u8 = 2;
pub const PH_DB: u8 = 3;
pub const PH_Z: u8 = 4;

#[derive(Clone, Copy)]
pub struct Ocomp {
    /// Phase of the coming conversions (PH_*).
    pub ph: u8,
    /// Conversions seen in this phase.
    n: u8,
    /// The row's R23, R24, R28, R31 as the chip has them; R23 = 0: not
    /// read yet (`fresh`; the ohm rows' R23 has ENAD1, bit 7, set).
    regs: [u8; 4],
    /// The last codes (`RES:OCOM? DIAG`); `db` 0 = not measured yet.
    pub ca: i32,
    pub va: i32,
    pub vb: i32,
    pub db: i32,
    pub z: i32,
    /// The dropped conversion of each phase.
    pub sk: [i32; 5],
    /// (v_A - z) / c_A; NaN until a pair with |c_A| >= IA_MIN.
    pub ia: f32,
    reads: u8,
    /// R22 the codes were taken at.
    osr: u8,
    /// A reading waits for d_B and z.
    wait: bool,
}

impl Ocomp {
    pub const NEW: Ocomp = Ocomp { ph: PH_A, n: 0, regs: [0; 4], ca: 0, va: 0, vb: 0, db: 0, z: 0, sk: [0; 5], ia: f32::NAN, reads: 0, osr: 0, wait: false };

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
    /// written; the conversion this came with, at R22 `osr`, is the dropped
    /// one).
    pub fn begin(&mut self, regs: [u8; 4], osr: u8) {
        *self = Ocomp::NEW;
        self.regs = regs;
        self.osr = osr;
        self.n = 1;
    }

    /// R23, R24, R28, R31 of phase `ph` (R23 as the row has it: the caller
    /// writes it with ENAD1 off first, the others, then it).
    pub fn regs_of(&self, ph: u8) -> [u8; 4] {
        let [r23, r24, r28, r31] = self.regs;
        let tap_b = (r31 & 0xF0) | TAP_B;
        let sdio = r24 & 0x08;
        match ph {
            PH_A => [r23, r24, r28, r31],
            PH_VA => [r23, r24, R28_N, r31],
            PH_VB => [r23, r24, R28_N, tap_b],
            PH_DB => [r23, IN_DROP | sdio, R28_N, tap_b],
            _ => [r23, IN_ZERO | sdio, R28_N, tap_b],
        }
    }

    fn enter(&mut self, ph: u8) -> [u8; 4] {
        self.ph = ph;
        self.n = 0;
        self.regs_of(ph)
    }

    /// One AD1 result, converted at R22 `osr`. `.0`: the registers to
    /// write (a phase ended); `.1`: the effective code when a reading is
    /// complete.
    pub fn step(&mut self, code: i32, osr: u8) -> (Option<[u8; 4]>, Option<i32>) {
        if osr != self.osr {
            // Another OSR: this reading over, d_B and z again.
            self.osr = osr;
            self.db = 0;
            self.reads = 0;
            self.wait = false;
            return (Some(self.enter(PH_A)), None);
        }
        self.n = self.n.saturating_add(1);
        if self.n <= SKIP {
            self.sk[(self.ph as usize).min(4)] = code;
            return (None, None);
        }
        match self.ph {
            PH_A => {
                self.ca = code;
                (Some(self.enter(PH_VA)), None)
            }
            PH_VA => {
                self.va = code;
                (Some(self.enter(PH_VB)), None)
            }
            PH_VB => {
                self.vb = code;
                self.reads += 1;
                if self.db == 0 || self.reads >= RHO_EVERY {
                    // The first reading waits for d_B and z.
                    self.reads = 0;
                    self.wait = self.db == 0;
                    let out = if self.db != 0 { Some(self.eff()) } else { None };
                    (Some(self.enter(PH_DB)), out)
                } else {
                    (Some(self.enter(PH_A)), Some(self.eff()))
                }
            }
            PH_DB => {
                self.db = if code == 0 { 1 } else { code };
                (Some(self.enter(PH_Z)), None)
            }
            _ => {
                self.z = code;
                let out = if self.wait { Some(self.eff()) } else { None };
                self.wait = false;
                (Some(self.enter(PH_A)), out)
            }
        }
    }

    /// The compensated code of the last A / VA / VB (and updates ia); c_A
    /// itself when a code is clipped or nothing is known yet.
    pub fn eff(&mut self) -> i32 {
        let (ca, va, vb) = (self.ca, self.va, self.vb);
        if ca.abs() >= CLIP || va.abs() >= CLIP || vb.abs() >= CLIP || self.db == 0 {
            return ca;
        }
        if ca.abs() >= IA_MIN {
            let ia = (va - self.z) as f32 / ca as f32;
            if ia > 0.0 {
                self.ia = ia;
            }
        }
        let ia = self.ia;
        if !(ia > 0.0) {
            return ca;
        }
        let rho = (self.db - self.z) as f32 / (K * ia);
        if !(rho > 0.0 && rho < 0.6) {
            return ca;
        }
        ((va - vb) as f32 / (ia * (1.0 - rho))) as i32
    }

    /// I_B / I_A as last used (NaN: not known), `RES:OCOM? DIAG`.
    pub fn rho(&self) -> f32 {
        (self.db - self.z) as f32 / (K * self.ia)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: [u8; 4] = [0x83, 0x35, 0x00, 0xD2];

    /// The codes of Rx with series voltage e (V): I_A, I_B (A), Rref
    /// (ohm), fixed-reference zero z (codes); h = codes per volt.
    fn codes(rx: f32, e: f32, ia: f32, ib: f32, rref: f32, z: i32) -> (i32, i32, i32, i32) {
        let h = K / 1.25;
        let ca = (K * (rx + e / ia) / rref) as i32;
        let v = |i: f32| (h * (i * rx + e)) as i32 + z;
        (ca, v(ia), v(ib), (h * ib * rref) as i32 + z)
    }

    fn feed(o: &mut Ocomp, c: [i32; 3]) -> Option<i32> {
        feed_at(o, c, 0x16)
    }

    fn feed_at(o: &mut Ocomp, c: [i32; 3], osr: u8) -> Option<i32> {
        let mut out = None;
        for x in c {
            o.step(0, osr);
            out = o.step(x, osr).1;
        }
        out
    }

    #[test]
    fn plan_first_reading_waits_for_the_drop_and_zero() {
        let (ca, va, vb, db) = codes(114.5, 0.0, 0.81e-3, 36e-6, 1000.0, 300);
        let mut o = Ocomp::NEW;
        o.begin(ROW, 0x16);
        assert_eq!(o.step(ca, 0x16), (Some([0x83, 0x35, 0x31, 0xD2]), None));
        o.step(0, 0x16);
        assert_eq!(o.step(va, 0x16), (Some([0x83, 0x35, 0x31, 0xD7]), None));
        o.step(0, 0x16);
        assert_eq!(o.step(vb, 0x16), (Some([0x83, 0x11, 0x31, 0xD7]), None));
        o.step(0, 0x16);
        assert_eq!(o.step(db, 0x16), (Some([0x83, 0xB5, 0x31, 0xD7]), None));
        o.step(0, 0x16);
        let (w, out) = o.step(300, 0x16);
        assert_eq!(w, Some(ROW));
        let got = out.unwrap();
        assert!((got - ca).abs() <= 3, "{got} {ca}");
        // Then a reading per A / VA / VB, the drop and zero every 8.
        for k in 1..=RHO_EVERY {
            assert!(feed(&mut o, [ca, va, vb]).is_some());
            assert_eq!(o.ph, if k == RHO_EVERY { PH_DB } else { PH_A });
        }
    }

    #[test]
    fn series_voltage_and_zero_cancel() {
        for (rx, ia, ib, rref) in [(114.5f32, 0.81e-3, 36e-6, 1000.0f32), (4700.0, 0.19e-3, 8e-6, 10e3), (50e3, 20e-6, 0.9e-6, 100e3), (0.5, 0.85e-3, 37e-6, 1000.0)] {
            for e in [-0.75e-3f32, -0.05e-3, 0.0, 0.3e-3] {
                for z in [0, 3000, -20000] {
                    let (ca, va, vb, db) = codes(rx, e, ia, ib, rref, z);
                    let mut o = Ocomp::NEW;
                    o.begin(ROW, 0x16);
                    o.n = 0; // (`feed` gives every phase its dropped conversion)
                    // A first reading with e = 0 sets ia (shorted leads keep
                    // the one before).
                    let (c0, v0, w0, _) = codes(rx.max(50.0), 0.0, ia, ib, rref, z);
                    feed(&mut o, [c0, v0, w0]);
                    o.step(0, 0x16);
                    o.step(db, 0x16);
                    o.step(0, 0x16);
                    o.step(z, 0x16);
                    let got = feed(&mut o, [ca, va, vb]).unwrap() as f32 * rref / K;
                    let want = rx;
                    assert!((got - want).abs() < 2e-4 * want + 2e-3, "rx {rx} e {e} z {z}: {got}");
                }
            }
        }
    }

    #[test]
    fn an_osr_change_restarts_and_measures_the_zero_again() {
        let (ca, va, vb, db) = codes(114.5, 0.0, 0.81e-3, 36e-6, 1000.0, 1052);
        let mut o = Ocomp::NEW;
        o.begin(ROW, 0x15);
        o.n = 0;
        assert!(feed_at(&mut o, [ca, va, vb], 0x15).is_none());
        o.step(0, 0x15);
        o.step(db, 0x15);
        o.step(0, 0x15);
        assert!(o.step(1052, 0x15).1.is_some());
        o.step(0, 0x15);
        o.step(ca, 0x15);
        // R22 now the steady one: back to A, the drop and zero next.
        assert_eq!(o.step(0, 0x16), (Some(ROW), None));
        assert_eq!(o.db, 0);
        let (ca, va, vb, db) = codes(114.5, 0.0, 0.81e-3, 36e-6, 1000.0, 30);
        assert!(feed(&mut o, [ca, va, vb]).is_none());
        o.step(0, 0x16);
        o.step(db, 0x16);
        o.step(0, 0x16);
        let got = o.step(30, 0x16).1.unwrap();
        assert!((got - ca).abs() <= 3, "{got} {ca}");
        assert_eq!(o.z, 30);
    }

    #[test]
    fn no_compensation_when_clipped_or_unknown() {
        let mut o = Ocomp::NEW;
        o.ca = 1000;
        o.va = 500;
        o.vb = 20;
        assert_eq!(o.eff(), 1000); // no d_B yet
        o.db = 200_000;
        assert_eq!(o.eff(), 1000); // |c_A| too small for ia, none before
        o.ca = 8_300_000;
        assert_eq!(o.eff(), 8_300_000);
    }

    #[test]
    fn registers_keep_sdio_and_the_variant_tap() {
        let mut o = Ocomp::NEW;
        o.begin([0x83, 0x3D, 0x00, 0xD5], 0x16);
        assert_eq!(o.regs_of(PH_VB), [0x83, 0x3D, 0x31, 0xD7]);
        assert_eq!(o.regs_of(PH_DB), [0x83, 0x19, 0x31, 0xD7]);
        assert_eq!(o.regs_of(PH_Z), [0x83, 0xBD, 0x31, 0xD7]);
        assert_eq!(o.regs_of(PH_VA), [0x83, 0x3D, 0x31, 0xD5]);
    }
}
