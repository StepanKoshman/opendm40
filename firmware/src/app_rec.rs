//! The Limits and Record pages, the CSV recording's and the fast logger's
//! buttons (app.rs `App`).

use super::*;

impl App {
    /// View::Limits: AutoHold and the limits of the current function.
    pub(super) fn limits_page(&self) {
        let slot = crate::meter::lim_slot(self.dmm.func_shown());
        let l = self.meter.lim[slot];
        let unit = self.lim_unit();
        let dec = match self.last_raw {
            Some(r) if r.main.unit == unit => r.main.dec,
            _ => 3,
        };
        let fmt = |b: &mut [u8; 32], v: Option<f32>| -> usize {
            let Some(v) = v else {
                b[..2].copy_from_slice(b"--");
                return 2;
            };
            let mut t = [0u8; 16];
            let s = dmm::format(&mut t, v / crate::meter::unit_scale(unit), dec);
            let u = kp_unit_text(unit);
            let mut n = 0;
            for part in [s.as_bytes(), b" ", u.as_bytes()] {
                let k = part.len().min(32 - n);
                b[n..n + k].copy_from_slice(&part[..k]);
                n += k;
            }
            n
        };
        let (mut hb, mut lb) = ([0u8; 32], [0u8; 32]);
        let hn = fmt(&mut hb, l.hi);
        let ln = fmt(&mut lb, l.lo);
        let onoff = |b: bool| if b { "ON" } else { "OFF" };
        let vals: [&str; 9] = [
            onoff(self.meter.ahold),
            onoff(l.on),
            core::str::from_utf8(&hb[..hn]).unwrap_or(""),
            core::str::from_utf8(&lb[..ln]).unwrap_or(""),
            "",
            "",
            "",
            onoff(self.meter.lim_beep),
            ui::REC_INTERVALS[self.rec_ival()],
        ];
        let mut t = [0u8; 32];
        let pre = b"Hold & Limits: ";
        t[..pre.len()].copy_from_slice(pre);
        let name = crate::meter::LIM_NAMES[slot].as_bytes();
        t[pre.len()..pre.len() + name.len()].copy_from_slice(name);
        let title = core::str::from_utf8(&t[..pre.len() + name.len()]).unwrap_or("");
        ui::list_page(title, &ui::LIMIT_ROWS, &vals);
    }

    /// View::Record (decision 2026-10-22 #1): interval / duration of the
    /// next recording, the free-time estimate from the scan on page entry
    /// (free bytes x 2 B/row at the interval, or at the measured reading
    /// period in every-reading mode), Start / Stop.
    #[inline(never)] // .cold (link-native.x): a page draw
    pub(super) fn record_page(&self) {
        let (ii, di) = crate::csvlog::next();
        if self.rec_fast {
            return self.record_page_fast(di);
        }
        // On change: at most a row per reading, as every reading.
        let row_ms = match crate::csvlog::INTERVALS_S.get(ii as usize).copied().unwrap_or(0) {
            0 => match self.dmm.reading_period_ms() {
                0 => 100,
                p => p,
            },
            s => s * 1000,
        };
        let mut b = [0u8; 32];
        let free = match self.rec_free {
            Ok(f) => {
                let h = crate::csvlog::est_hours(f, row_ms);
                let mut n = 0;
                let mut put = |p: &[u8]| {
                    let k = p.len().min(32 - n);
                    b[n..n + k].copy_from_slice(&p[..k]);
                    n += k;
                };
                if h == 0 {
                    put(b"< 1 h");
                } else {
                    let mut d = [0u8; 10];
                    let mut i = d.len();
                    let mut v = h;
                    loop {
                        i -= 1;
                        d[i] = b'0' + (v % 10) as u8;
                        v /= 10;
                        if v == 0 {
                            break;
                        }
                    }
                    put(b"about ");
                    put(&d[i..]);
                    put(b" h");
                }
                // The cap: one recording ends after 49.7 days (u32 ms).
                put(if h >= crate::csvlog::EST_CAP_H { b" (limit)" } else { b" left" });
                core::str::from_utf8(&b[..n]).unwrap_or("")
            }
            Err(crate::csvlog::GErr::Busy) => "-- (disk busy)",
            Err(_) => "-- (no disk)",
        };
        let ci = crate::csvlog::change() as usize;
        ui::record_page([ui::REC_INTERVALS[ii as usize], ui::REC_CHANGES[ci], ui::REC_DURATIONS[di as usize]], free, crate::csvlog::active());
    }

    /// The Record page's interval index (REC_FAST for the fast logger).
    pub(super) fn rec_ival(&self) -> usize {
        if self.rec_fast { ui::REC_FAST } else { crate::csvlog::next().0 as usize }
    }

    /// The Record page with "Fast": the estimate at the fast logger's rate
    /// for this function (fastlog::rate_for: AD1 in DC V / mV / A, AD2 in
    /// the AC rows; none elsewhere) and its ~3 bytes per sample.
    pub(super) fn record_page_fast(&self, di: u8) {
        let mut b = [0u8; 32];
        let mut n = 0;
        let mut put = |p: &[u8]| {
            let k = p.len().min(32 - n);
            b[n..n + k].copy_from_slice(&p[..k]);
            n += k;
        };
        let num = |v: u32, put: &mut dyn FnMut(&[u8])| {
            let mut d = [0u8; 10];
            let mut i = d.len();
            let mut x = v;
            loop {
                i -= 1;
                d[i] = b'0' + (x % 10) as u8;
                x /= 10;
                if x == 0 {
                    break;
                }
            }
            put(&d[i..]);
        };
        let txt = match (self.fast_rate(), self.rec_free) {
            (None, _) => "-- (DC/AC V or A only)",
            (Some(_), Err(crate::csvlog::GErr::Busy)) => "-- (disk busy)",
            (Some(_), Err(_)) => "-- (no disk)",
            (Some((hz, ad2)), Ok(f)) => {
                let s = f as u64 / (hz.max(1) as u64 * if ad2 { crate::fastlog::BPS_AD2 } else { crate::fastlog::BPS_AD1 } as u64);
                num(hz, &mut put);
                put(b"/s, ");
                if s >= 7200 {
                    num((s / 3600) as u32, &mut put);
                    put(b" h left");
                } else if s >= 120 {
                    num((s / 60) as u32, &mut put);
                    put(b" min left");
                } else {
                    // Under 2 min: seconds, not "0 min" / "1 min" (76800
                    // S/s on a 5.9 MB disk: ~25 s at 3 B/sample).
                    num(s as u32, &mut put);
                    put(b" s left");
                }
                core::str::from_utf8(&b[..n]).unwrap_or("")
            }
        };
        ui::record_page([ui::REC_INTERVALS[ui::REC_FAST], ui::REC_CHANGES[crate::csvlog::change() as usize], ui::REC_DURATIONS[di as usize]], txt, crate::fastlog::active());
    }

    /// The fast logger's (rate S/s, AD2) for the current function: AD2 in
    /// the stock AC rows, AD1 in DC V / mV / A (logger.rs `mode_ok`), at
    /// the logger's LOG:SRATe / LOG:OSR + CHOP rate (main.rs keeps
    /// fastlog::rates current); None elsewhere.
    pub fn fast_rate(&self) -> Option<(u32, bool)> {
        let m = self.dmm.mode();
        let (osr, chop, req) = crate::fastlog::cfg();
        let ad1 = 1_000_000 / crate::hy3131::ad1_period_us(osr, chop).max(1);
        let ad2 = crate::hy3131::ad2_rate_mhz(crate::hy3131::ad2_r26_for(req, chop)) / 1000;
        if matches!(self.dmm.func(), 16 | 17 | dmm::FUNC_V_AUTO | dmm::FUNC_A_AUTO) || self.dmm.pw.on {
            None
        } else {
            crate::logger::Logger::ad1_first(m).map(|a| if a { (ad2, true) } else { (ad1, false) })
        }
    }

    /// Record page Start / Stop with "Fast" (main.rs runs the fast logger:
    /// it owns the logger; its panel takes over the screen). True: the
    /// page was left / nothing more to draw.
    #[inline(never)]
    pub(super) fn record_fast_tap(&mut self, now: u64, clk: &mut Clock) -> bool {
        if crate::fastlog::active() {
            self.fast_req = Some(FastReq::Stop);
            return false;
        }
        if self.fast_rate().is_none() {
            self.beep(now, 300);
            self.toast(now, "Fast: DC/AC V or A only", false);
            return true;
        }
        let di = crate::csvlog::next().1 as usize;
        self.fast_req = Some(FastReq::Start(crate::csvlog::DURATIONS_S[di]));
        self.beep(now, 60);
        let v = self.back_view;
        self.show(v, clk);
        true
    }

    /// main.rs: the Record page's fast-logger request, once.
    pub fn take_fast_req(&mut self) -> Option<FastReq> {
        self.fast_req.take()
    }

    /// A Record page request waits (`take_fast_req`).
    #[inline(always)]
    pub fn fast_req_pending(&self) -> bool {
        self.fast_req.is_some()
    }

    /// main.rs: a fast-logger session ended (`fastlog::ended`).
    pub fn fast_ended(&mut self, now: u64, st: crate::fastlog::State, file: Option<u16>) {
        use crate::fastlog::State;
        let mut t = *b"Saved FAST000.DLG";
        let (txt, ok) = match (st, file) {
            (State::Done | State::Full, Some(n)) => {
                t[10] = b'0' + (n / 100 % 10) as u8;
                t[11] = b'0' + (n / 10 % 10) as u8;
                t[12] = b'0' + (n % 10) as u8;
                (core::str::from_utf8(&t).unwrap_or("Saved"), true)
            }
            (State::Done, None) => ("Fast log cancelled", true),
            (State::Full, None) => ("Disk full", false),
            (State::NoDisk, _) => ("No disk", false),
            _ => ("Fast log failed", false),
        };
        self.toast(now, txt, ok);
        self.beep(now, if ok { 100 } else { 500 });
        self.invalidate();
    }

    /// Open the Record page from the current page (range page, Power
    /// Settings, temperature page, Hold & Limits), which MENU / Back on it
    /// return to. The estimate's disk scan: on entry only, never while a
    /// commit holds the disk (Busy then).
    pub(super) fn record_open(&mut self, clk: &mut Clock) {
        self.rec_back = self.view;
        self.rec_free = crate::csvlog::free_bytes();
        self.show(View::Record, clk);
    }

    /// Start a CSV recording of the current DMM function (DMM page swipe
    /// down, SCPI LOG:CSV ON). False: no reading of the function yet, a
    /// recording is already running.
    #[inline(never)] // .cold (link-native.x): once per recording
    pub fn rec_start(&mut self, now: u64) -> bool {
        let Some(r) = self.meter.live().copied() else { return false };
        // A scope record being saved / read reaches the FIFO: not now.
        if !self.scope.lendable(crate::recmem::Part::Fifo) {
            return false;
        }
        let func = crate::meter::func_of(&r);
        let range = if r.auto { "AUTO" } else { "MANUAL" };
        if !crate::csvlog::start(crate::csvlog::func_label(func), crate::meter::base_unit(r.main.unit), range, now, self.scope.vacate(crate::recmem::Part::Fifo)) {
            return false;
        }
        self.rec_func = func;
        true
    }

    /// Why a CSV recording cannot start now (SCPI LOG:CSV ON; the pages
    /// that start one are not reachable then): the Wave view and the inrush
    /// page stream AD2 and pause the DMM poll, so it would record no rows
    /// (device 9d56ca6: accepted, READ? 9.9E37; docs/ram-budget.md, the
    /// logger::RING row). Their own entries refuse a running recording.
    pub fn rec_conflict(&self) -> Option<&'static str> {
        if self.scope.wave_on() {
            Some("Settings conflict: Wave view")
        } else if self.view == View::Inrush {
            Some("Settings conflict: inrush page")
        } else {
            None
        }
    }

    /// DMM page swipe down: stop a running recording (its result toast
    /// follows when the last rows are on the disk), or start one.
    pub(super) fn rec_toggle(&mut self, now: u64) {
        if crate::csvlog::active() {
            crate::csvlog::stop();
            self.beep(now, 60);
        } else if self.rec_start(now) {
            self.beep(now, 60);
            self.toast(now, "Recording CSV", true);
        } else {
            self.beep(now, 300);
            self.toast(now, "No reading to log", false);
        }
    }

    /// The outcome of a finished CSV recording.
    pub(super) fn rec_toast(&mut self, now: u64, st: crate::csvlog::Status) {
        use crate::csvlog::State;
        let mut t = *b"Saved LOG000.DLG";
        let (txt, ok) = match (st.state, st.file) {
            (State::Done, Some(n)) => {
                t[9] = b'0' + (n / 100 % 10) as u8;
                t[10] = b'0' + (n / 10 % 10) as u8;
                t[11] = b'0' + (n % 10) as u8;
                (core::str::from_utf8(&t).unwrap_or("Saved"), true)
            }
            (State::Full, _) => ("Disk full: log ended", false),
            (State::NoDisk, _) => ("No disk", false),
            _ => ("Log failed", false),
        };
        self.toast(now, txt, ok);
        self.beep(now, if ok { 100 } else { 500 });
    }

    pub(super) fn shot_toast(&mut self, now: u64, shot: crate::screenshot::Shot) {
        use crate::screenshot::Shot;
        self.last_input = now;
        let mut t = *b"Saved S000.BMP";
        let (txt, ok) = match shot {
            Shot::Saved(n) => {
                t[7] = b'0' + (n / 100 % 10) as u8;
                t[8] = b'0' + (n / 10 % 10) as u8;
                t[9] = b'0' + (n % 10) as u8;
                (core::str::from_utf8(&t).unwrap_or("Saved"), true)
            }
            Shot::NoDisk => ("No disk", false),
            Shot::Full => ("Disk full", false),
            Shot::Error => ("Screenshot failed", false),
            Shot::Busy => ("Disk busy", false),
        };
        self.toast(now, txt, ok);
        self.beep(now, if ok { 100 } else { 500 });
    }
}
