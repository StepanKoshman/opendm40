//! The scope engine: gain, offsets and the trigger levels (methods of `Scope`,
//! scope.rs).

use crate::num::F32Ops;
use super::*;

impl Scope {
    /// Analog rails: DMM side PE2, scope / generator side PC4 (the stock
    /// raises PC4 on its scope / generator pages and PE2 on the DMM page, never
    /// both). A rail that comes up does so 10 ms before one goes down, as the
    /// stock page switch; at least one rail stays on. Cheap when nothing
    /// changes (called every tick by App::update_rails). Decided on the pins' real levels, not on what was last asked: a rail
    /// can never be believed on while it is off, so one of the two always
    /// stays on (both off drops the power hold).
    pub fn rails(&mut self, dmm: bool, scope: bool, clk: &mut crate::clock::Clock) {
        let dmm = dmm || !scope;
        let (pe2, pc4) = (rail_on(GPIOE, 2), rail_on(GPIOC, 4));
        if dmm == pe2 && scope == pc4 {
            self.dmm_on = dmm;
            self.powered = scope;
            return;
        }
        if scope && !pc4 {
            pin(GPIOC, 4, true);
            out(GPIOC, 4);
            self.relay_until = clk.now_ms() + 200;
        }
        if dmm && !pe2 {
            pin(GPIOE, 2, true);
            out(GPIOE, 2);
        }
        if (!scope && pc4) || (!dmm && pe2) {
            clk.delay_ms(10);
        }
        if !scope && (pc4 || self.powered) {
            self.halt();
            pin(GPIOC, 4, false);
            out(GPIOC, 4);
        }
        if !dmm && pe2 {
            pin(GPIOE, 2, false);
            out(GPIOE, 2);
        }
        self.powered = scope;
        self.dmm_on = dmm;
    }

    /// DMM rail (PE2) on.
    pub fn dmm_rail(&self) -> bool {
        self.dmm_on
    }

    pub fn powered(&self) -> bool {
        self.powered
    }

    pub(super) fn gain(&self, r: usize) -> (f32, f32) {
        cal_pair(0x08, r, (G_DEFAULT[r], 512.0))
    }

    /// Hardware range of the codes currently being served: the capture range
    /// of the stored record while stopped, else the live range. A V/div change
    /// while stopped then rescales the old codes with the gain they were taken
    /// at (a digital vertical zoom) instead of re-mapping them with the new
    /// range's gain. Right after STOP the two are equal, so the re-render maps
    /// every code to the same row as the live frame did.
    pub(super) fn code_range(&self) -> usize {
        if !self.s.run && self.stored_valid { self.stored_range } else { self.s.range }
    }

    /// Zero calibration of the live range (position 0): `mean` = the mean
    /// code of a record with 0 V at the input. Adds its error to the trim
    /// and returns it (codes); None (nothing changed): more than 48 codes
    /// off, not a zero input.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.a2.zero_add")] // region A2: C and B are full
    pub fn zero_add(&mut self, mean: f32) -> Option<f32> {
        let r = self.s.range;
        let e = mean - self.gain(r).1;
        let t = ztrim()[r] as f32 + 2.0 * e;
        if !(e.abs() <= 48.0) || !(t.abs() <= 127.0) {
            return None;
        }
        ztrim()[r] = (t + if t < 0.0 { -0.5 } else { 0.5 }) as i8;
        Some(e)
    }

    /// Voltage of ADC code g1 (stock v_c = pos * X / 141, FUN_080301a0): the
    /// offset PWM (apply) puts 0 V at code g1 - pos*..., so code g1 sits on
    /// the centre row whatever the position, and the position is already in
    /// the codes. Uses the capture position / range of the stored record
    /// while stopped (a position drag then moves the stored trace, as the
    /// stock STOP re-render).
    pub(super) fn v_centre(&self) -> f32 {
        let (vd, pos) = if !self.s.run && self.stored_valid { (self.stored_vdiv, self.stored_pos) } else { (self.s.vdiv1(), self.s.pos) };
        pos as f32 * 4.0 * vd * self.s.probe / 141.0
    }

    /// ADC code -> volts (FUN_080301a0: v_c + (code - g1) X_r P / (g0 - g1)).
    /// The probe is the current one: it only relabels (stock: "P scales the
    /// sample map and the displayed V/div only"), so a probe change while
    /// stopped relabels the stored trace without moving it.
    pub fn volts(&self, code: f32) -> f32 {
        if self.wave {
            let (a, b) = if !self.s.run && self.stored_valid { self.stored_ab } else { (wv().sc.a, wv().sc.b) };
            return a + b * code;
        }
        let r = self.code_range();
        let (g0, g1) = self.gain(r);
        self.v_centre() + (code - g1) * XR[r] / (g0 - g1) * self.s.probe
    }

    /// Volts -> screen row (FUN_08030146): 140 + pos - 141 v / (4 V/div).
    pub fn row_of_volts(&self, v: f32) -> f32 {
        140.0 + self.s.pos as f32 - 141.0 * v / (4.0 * self.vdiv())
    }

    /// Volts (wave: SI, V or A) per division at the probe tip / the jacks.
    pub fn vdiv(&self) -> f32 {
        if self.wave { wv().sc.vdiv } else { self.s.vdiv1() * self.s.probe }
    }

    pub fn row_of_code(&self, code: f32) -> f32 {
        self.row_of_volts(self.volts(code))
    }

    /// TRIG:LEV: the level in volts as given, also off screen (its marker
    /// on the nearest edge row, as a level kept across a zoom). Returns the
    /// marker row for the settings the caller applies next (`apply` keeps
    /// the volts: the row does not move on its own).
    pub fn set_trig_volts(&mut self, v: f32) -> i32 {
        let r = self.row_of_volts(v);
        let row = if r.is_finite() { (if r >= 0.0 { r + 0.5 } else { r - 0.5 }).fclamp(-10.0, 290.0) as i32 } else { self.s.trig_row };
        self.trig_v = v;
        self.s.trig_row = row;
        row
    }

    pub fn trig_volts(&self) -> f32 {
        if self.trig_v.is_finite() { self.trig_v } else { self.row_volts(self.s.trig_row) }
    }

    /// The runt's second level in volts (as `trig_volts`).
    pub fn runt_volts(&self) -> f32 {
        if self.runt_v.is_finite() { self.runt_v } else { self.row_volts(self.s.runt_row) }
    }

    /// V/div under settings `s` (the live wave scale in the wave view).
    pub(super) fn vdiv_of(&self, s: &Settings) -> f32 {
        if self.wave { wv().sc.vdiv } else { s.vdiv1() * s.probe }
    }

    /// Keep the levels in volts across the change self.s -> `s` (`apply`,
    /// `preview`): a row that did not move, or moved only with the position
    /// (CH1 drag / centring keep the level's volts), is re-derived from the
    /// volts at the new scale (clamped to the screen rows -10..290, the
    /// level itself stays: off screen its marker sits at the edge); a row
    /// moved on its own (a level drag, AUTO, TRIG:LEV) sets the volts.
    pub(super) fn sync_levels(&mut self, s: &mut Settings) {
        let o = self.s;
        let vd = self.vdiv_of(s);
        let dp = s.pos - o.pos;
        let volts = |row: i32| (140.0 + s.pos as f32 - row as f32) * 4.0 * vd / 141.0;
        let row = |v: f32| {
            let r = 140.0 + s.pos as f32 - 141.0 * v / (4.0 * vd);
            if r.is_finite() { (if r >= 0.0 { r + 0.5 } else { r - 0.5 }).fclamp(-10.0, 290.0) as i32 } else { 140 }
        };
        let follows = |new: i32, old: i32| new == old || new == old + dp;
        if self.trig_v.is_finite() && follows(s.trig_row, o.trig_row) {
            s.trig_row = row(self.trig_v);
        } else {
            self.trig_v = volts(s.trig_row);
        }
        if self.runt_v.is_finite() && follows(s.runt_row, o.runt_row) {
            s.runt_row = row(self.runt_v);
        } else {
            self.runt_v = volts(s.runt_row);
        }
    }

    /// Forget the levels' volts: the next `apply` takes them from its rows
    /// (settings loaded from flash at their saved scale, the wave view's /
    /// MCX's own settings swapped in).
    pub fn levels_reset(&mut self) {
        self.trig_v = f32::NAN;
        self.runt_v = f32::NAN;
    }

    /// The levels' rows again at the current scale (the wave view's DMM
    /// range changed outside `apply`).
    pub(super) fn levels_follow(&mut self) {
        let mut s = self.s;
        self.sync_levels(&mut s);
        self.s.trig_row = s.trig_row;
        self.s.runt_row = s.runt_row;
    }

    /// Screen row (unrounded, unclamped) of a level in volts.
    pub(super) fn level_row(&self, v: f32, row: i32) -> f32 {
        let r = self.row_of_volts(v);
        if v.is_finite() && r.is_finite() { r } else { row as f32 }
    }

    /// Trigger level in ADC codes of the live range: relative to the centre
    /// row (code g1), since the offset PWM already shifted the codes by the
    /// position (stock FUN_08020e2a: code = v/k - c with the position in v
    /// and in c). Was g1 + trig_volts * k, which counted the position twice:
    /// after AUTOSET on a 0..9.6 V square (5 V/div, pos 33) the level sat at
    /// 9.36 V for a badge of 4.68 V.
    /// From the level in volts (`trig_v`): a level off screen after a zoom
    /// stays where it is, not at the clamped marker row.
    pub(super) fn trig_code(&self) -> i32 {
        self.code_of_row(self.level_row(self.trig_v, self.s.trig_row))
    }

    /// ADC code of the runt's second level (from `runt_v`).
    pub(super) fn runt_code(&self) -> i32 {
        self.code_of_row(self.level_row(self.runt_v, self.s.runt_row))
    }

    /// ADC code of a level row (trig_code; the runt's second level).
    pub(super) fn code_of_row(&self, row: f32) -> i32 {
        if self.wave {
            // The wave codes are not shifted by the position (no offset
            // PWM): the level row's SI value through the live scale.
            let v = (140.0 + self.s.pos as f32 - row) * 4.0 * self.vdiv() / 141.0;
            let c = (v - wv().sc.a) / wv().sc.b;
            return if c.is_finite() { c.fclamp(-100.0, 1124.0) as i32 } else { 512 };
        }
        let r = self.s.range;
        let (g0, g1) = self.gain(r);
        let dv = (140.0 - row) * 4.0 * self.s.vdiv1() / 141.0;
        let c = g1 + dv * (g0 - g1) / XR[r];
        // Off screen (a level kept across a zoom): beyond the ADC span, no
        // crossing (i32 range kept sane).
        if c.is_finite() { c.fclamp(-100_000.0, 100_000.0) as i32 } else { g1 as i32 }
    }

    /// Volts of a level row (the runt's second level).
    pub fn row_volts(&self, row: i32) -> f32 {
        (140.0 + self.s.pos as f32 - row as f32) * 4.0 * self.vdiv() / 141.0
    }

    /// Software trigger of a pulse / runt type in a linear record: the
    /// trigger point in [lo, hi), or None (trigsoft.rs).
    pub(super) fn find_soft(&self, d: Codes, lo: usize, hi: usize) -> Option<usize> {
        let l = self.trig_code();
        let w = self.s.pwidth * self.sample_rate() as f32;
        match self.s.ttype {
            crate::trigsoft::PULSE => crate::trigsoft::pulse(&d, lo, hi, l, self.s.rising, self.s.pcond, w),
            _ => crate::trigsoft::runt(&d, lo, hi, l, self.runt_code(), self.s.rising),
        }
    }
}
