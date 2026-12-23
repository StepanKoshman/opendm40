//! The number keypad (app.rs `App`): opening it for a value, its labels, the
//! value it gives.

use crate::num::F32Ops;
use super::*;

impl App {
    /// Keypad kind for the current target (ui::KP_*).
    #[inline(never)] // size
    pub(super) fn kp_kind(&self) -> u8 {
        match self.kp_target {
            0 => ui::KP_FREQ,
            1 | 2 | 5 | KP_NTC_R25 | KP_NTC_BETA | KP_MOD_F | KP_AM_D | KP_FM_DEV => ui::KP_NUM,
            _ => ui::KP_SIGNED,
        }
    }

    /// The keypad edits a DMM setting (limits, temperature page): DMM
    /// rails, no generator status, back to that page.
    pub(super) fn kp_dmm(&self) -> bool {
        matches!(self.kp_target, 3 | 4 | KP_T_OFFS | KP_NTC_R25 | KP_NTC_BETA) || self.kp_target >= KP_TCOR
    }

    /// The function has a range page (MF opens it; its Limits button
    /// opens Hold & Limits). Without one MF opens Hold & Limits directly.
    pub(super) fn has_range_page(&self) -> bool {
        matches!(self.dmm.button(), Button::Volt | Button::Amp | Button::Ohm | Button::Cap | Button::Power) || self.dmm.hy_mode() == 15
    }

    /// Where MENU / Back on Hold & Limits return to: one page up, the range
    /// page it was opened from (#111), else the instrument.
    pub(super) fn limits_back(&self) -> View {
        if self.has_range_page() { View::Range } else { self.back_view }
    }

    /// Where OK / cancel / MENU on the keypad return to.
    pub(super) fn kp_back(&self) -> View {
        match self.kp_target {
            3 | 4 => View::Limits,
            KP_T_OFFS | KP_NTC_R25 | KP_NTC_BETA => View::Range,
            KP_MOD_F | KP_AM_D | KP_FM_DEV => View::GenMod,
            k if k >= KP_TCOR => View::Tcor,
            _ => View::Gen,
        }
    }

    /// Open the keypad for `target`. The generator targets open with the
    /// current value (and unit) prefilled and selected (ui-review #10); the
    /// DMM limits (3 / 4) open empty.
    pub(super) fn kp_open(&mut self, target: u8, clk: &mut Clock) {
        self.kp_target = target;
        self.kp_mult = b'K';
        let s = &self.gen.s;
        let mut t = [0u8; 16];
        let pre: &str = match target {
            0 => {
                // Integer in the largest unit that keeps it exact (the
                // frequency pad has no '.').
                let f = s.freq_hz;
                let (m, d) = if f >= 1_000_000 && f % 1_000_000 == 0 {
                    (b'M', 1_000_000)
                } else if f >= 1_000 && f % 1_000 == 0 {
                    (b'K', 1_000)
                } else {
                    (b'H', 1)
                };
                self.kp_mult = m;
                crate::dmm::format(&mut t, (f / d) as f32, 0)
            }
            1 => crate::dmm::format(&mut t, s.amp_v, 2),
            2 => crate::dmm::format(&mut t, s.duty as f32 / 100.0, 1),
            5 => s.offset_v.map_or("", |o| crate::dmm::format(&mut t, o, 2)),
            KP_T_OFFS => crate::dmm::format(&mut t, self.dmm.t_offs(self.dmm.t_sensor()), 1),
            KP_NTC_R25 => trim_zeros(crate::dmm::format(&mut t, self.dmm.ntc_user().0 / 1000.0, 3)),
            KP_NTC_BETA => crate::dmm::format(&mut t, self.dmm.ntc_user().1, 0),
            KP_MOD_F => trim_zeros(crate::dmm::format(&mut t, s.mod_hz, 2)),
            KP_AM_D => crate::dmm::format(&mut t, s.am_depth as f32, 0),
            KP_FM_DEV => crate::dmm::format(&mut t, s.fm_dev_hz, 0),
            k if k >= KP_TCOR => {
                let i = (k - KP_TCOR) as usize;
                let v = if i >= crate::dmm::TC_N { self.dmm.tc_t0() } else { self.dmm.tc_coef(i) };
                crate::dmm::format(&mut t, v, 1)
            }
            _ => "",
        };
        let n = pre.len().min(self.kp_buf.len() - 1);
        self.kp_buf[..n].copy_from_slice(&pre.as_bytes()[..n]);
        self.kp_n = n;
        self.kp_sel = n > 0;
        self.kp_edit = false;
        self.show(View::Keypad, clk);
    }

    pub(super) fn kp_labels(&self) -> (&'static str, &'static str) {
        match self.kp_target {
            0 => ("Frequency", match self.kp_mult {
                b'M' => "MHz",
                b'K' => "kHz",
                _ => "Hz",
            }),
            1 => ("Vpp", "V"),
            2 => ("Duty", "%"),
            5 => ("Offset", "V"),
            KP_T_OFFS => ("Offset", "\u{2103}"),
            KP_NTC_R25 => ("R25", "k"),
            KP_NTC_BETA => ("Beta", "K"),
            KP_MOD_F => ("Mod freq", "Hz"),
            KP_AM_D => ("AM depth", "%"),
            KP_FM_DEV => ("FM dev", "Hz"),
            k if k >= KP_TCOR => crate::tcorpage::kp_labels((k - KP_TCOR) as usize),
            3 => ("Upper", kp_unit_text(self.kp_unit)),
            _ => ("Lower", kp_unit_text(self.kp_unit)),
        }
    }

    /// The keypad's OK (a tap on the Keypad view: no stream runs there).
    #[inline(never)] // .cold (link-native.x)
    pub(super) fn kp_apply(&mut self) {
        let n = self.kp_n;
        if self.kp_target == 5 && n == 0 {
            // Offset: OK on an empty field = auto (stock 0..Vpp).
            let st = self.gen.s.with_offset(None);
            self.gen.apply(st);
            return;
        }
        let Some(v) = crate::scpi::parse_num(&self.kp_buf[..n]) else { return };
        match self.kp_target {
            k if k >= KP_TCOR => {
                let i = (k - KP_TCOR) as usize;
                if i >= crate::dmm::TC_N {
                    self.dmm.set_tc_t0(v);
                } else {
                    self.dmm.set_tc_coef(i, v);
                }
                return;
            }
            KP_T_OFFS => {
                let k = self.dmm.t_sensor();
                self.dmm.set_t_offs(k, v);
                return;
            }
            KP_NTC_R25 | KP_NTC_BETA => {
                // Limits: dmm.rs set_ntc_user (R25 100 ohm..10 Mohm, Beta
                // 1000..10000 K). Re-enter the sensor so the NTC entry range
                // (t_range0) follows a new R25.
                let (r25, b) = self.dmm.ntc_user();
                if self.kp_target == KP_NTC_R25 {
                    self.dmm.set_ntc_user(v * 1000.0, b);
                } else {
                    self.dmm.set_ntc_user(r25, v);
                }
                if self.dmm.t_sensor() == 6 {
                    self.ntc_reenter = true;
                }
                return;
            }
            _ => {}
        }
        if matches!(self.kp_target, 3 | 4) {
            // DMM limit, typed in the unit shown on the keypad; stored SI.
            // Setting a limit turns the check on.
            let si = v * crate::meter::unit_scale(self.kp_unit);
            let l = &mut self.meter.lim[crate::meter::lim_slot(self.dmm.func_shown())];
            if self.kp_target == 3 {
                l.hi = Some(si);
            } else {
                l.lo = Some(si);
            }
            l.on = true;
            self.meter.recheck();
            return;
        }
        let mut st = self.gen.s;
        match self.kp_target {
            0 => {
                let m = match self.kp_mult {
                    b'M' => 1e6,
                    b'K' => 1e3,
                    _ => 1.0,
                };
                // Keep the typed value; the output clamps it to the wave's
                // limit (gen::Gen::freq_clamped) and quantises it.
                st.freq_hz = gen::clamp_freq((v * m + 0.5).fmax(1.0) as u32);
            }
            1 => st = st.with_amp(v),
            5 => st = st.with_offset(Some(v)),
            KP_MOD_F => st.mod_hz = v,
            KP_AM_D => st.am_depth = v.fclamp(0.0, 100.0) as u8,
            KP_FM_DEV => st.fm_dev_hz = v.fmax(0.0),
            _ => st.duty = (v.fclamp(0.0, 100.0) * 100.0) as u16,
        }
        self.gen.apply(st);
    }
}
