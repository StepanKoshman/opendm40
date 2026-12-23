//! The scope page: the generator row and the math / FFT trace (methods of
//! `App`, scope_page.rs).

use crate::num::F32Ops;
use super::*;

impl App {
    // ------------------------------------------------------------ math / FFT

    /// A new frame with math on: FFT mode starts a spectrum job from the
    /// record around the frame (now, while its samples are still in the
    /// record; `step` finishes it over the next passes), ABS maps the shown
    /// columns.
    /// The GEN trace of frame `f` (`Cache::gseg`): the generator's volts
    /// over each column's samples, from the stored record's generator
    /// phase (scope `gen_sync`), on CH1's scale. Nothing for a roll /
    /// zoomed-out frame (columns, no samples) or a record without the
    /// phase.
    pub(super) fn sp_gen_frame(&mut self, f: &scope::Frame) {
        let c = cache();
        c.gseg = [su::EMPTY; scope::COLS];
        // The screen's part of the record (REF's window, scope_ref.rs) and
        // REF in the GEN trace's place while it is shown.
        let rec = self.scope.record();
        let t0 = self.scope.record_info().1;
        if let Some(off) = rec.offset_of(&f.data).filter(|_| f.data.len() >= 2 && !self.scope.wave_on()) {
            crate::scope_ref::window(off, f.data.len(), f.fs, t0);
            if !self.scope.gen_trace && crate::scope_ref::shown() {
                let z = 140.0 + self.scope.s.pos as f32;
                crate::scope_ref::cols(&mut c.gseg, off, f.data.len(), f.fs, t0, z, 141.0 / (4.0 * self.scope.vdiv()));
            }
        }
        if !self.scope.gen_trace || f.data.len() < 2 {
            return;
        }
        let Some(g) = self.scope.gen_sync() else { return };
        let rec = self.scope.record();
        let Some(off) = rec.offset_of(&f.data) else { return };
        let n = f.data.len();
        // On its own V/div (`gen_vdiv_idx`), CH1's zero row.
        let (z, k) = (140.0 + self.scope.s.pos as f32, 141.0 / (4.0 * su::VDIV_VAL[self.gen_vdiv_idx() as usize]));
        let row = |v: f32| (z - v * k).fclamp(-30000.0, 30000.0) as i16;
        for i in 0..scope::COLS {
            let (a, b) = if n >= scope::COLS {
                ((i * n / scope::COLS) as f64, ((i + 1) * n / scope::COLS).max(i * n / scope::COLS + 1) as f64)
            } else {
                // Fewer samples than columns: the column's own time span.
                let k = (n - 1) as f64 / (scope::COLS - 1) as f64;
                (i as f64 * k, (i as f64 + 1.0) * k)
            };
            let (lo, hi) = g.span(off as f64 + a, off as f64 + b);
            let (r1, r2) = (row(lo), row(hi));
            c.gseg[i] = (r1.min(r2), r1.max(r2));
        }
    }

    #[inline(never)] // size
    pub(super) fn sp_math_frame(&mut self, f: &scope::Frame) {
        let m = self.sp.math;
        if !m.on {
            return;
        }
        if m.mode != 5 {
            self.sp_math();
            return;
        }
        if self.scope.rolling() {
            // No linear record in roll: no spectrum.
            if fft().bins > 0 {
                fft().clear();
                self.sp_math();
            }
            return;
        }
        if fft().busy() {
            return;
        }
        let rec = self.scope.record();
        if rec.len() < crate::fft::N_MIN {
            return;
        }
        // The frame's window in the record (zoomed out past it: all of it).
        let (off, n) = if f.data.is_empty() {
            (0, rec.len())
        } else {
            let Some(o) = rec.offset_of(&f.data) else {
                return;
            };
            (o, f.data.len())
        };
        // N points: the window decimated by k (mean of k samples) when it
        // holds N or more, else N record samples centred on it (fast
        // timebases: a finer resolution than the screen span), else the
        // largest power of two the record holds.
        let nn = crate::fft::N;
        let (len, k, start) = if n >= nn {
            let k = n / nn;
            (nn, k, off + (n - nn * k) / 2)
        } else {
            let len = if rec.len() >= nn { nn } else { 1 << (usize::BITS - 1 - rec.len().leading_zeros()) };
            let c = off + n / 2;
            (len, 1, c.saturating_sub(len / 2).min(rec.len() - len))
        };
        let a = self.scope.volts(0.0);
        let b = self.scope.volts(1.0) - a;
        let Some(w) = fft_work(true) else {
            return;
        };
        crate::prof::enter(crate::prof::FFT);
        fft().load(w, &rec.sub(start, rec.len()), k, len, a, b, f.fs as f32, m.win);
        crate::prof::exit(crate::prof::FFT);
    }

    /// One slice of the spectrum job (every pass on the page): a finished
    /// spectrum is drawn.
    pub(super) fn sp_math_step(&mut self) {
        if unsafe { FFT_RETRY } && crate::diskbuf::fft_free() {
            unsafe { FFT_RETRY = false };
            self.scope_invalidate();
        }
        if !(self.sp.math.on && self.sp.math.mode == 5 && fft().busy()) {
            return;
        }
        let Some(w) = fft_work(false) else {
            return;
        };
        crate::prof::enter(crate::prof::FFT);
        let done = fft().step(w);
        crate::prof::exit(crate::prof::FFT);
        // (sp_math is its own FFT section, not nested.)
        if done {
            self.sp_math();
        }
    }

    /// FFT Hz/div choices of the current spectrum (zeros without one).
    pub(super) fn fft_hz_opts(&self) -> [f32; 4] {
        let f = fft();
        if f.bins < 2 {
            return [0.0; 4];
        }
        hz_opts(f.bin_hz * (f.bins - 1) as f32)
    }

    /// The math trace (`Graph::ma`) and the FFT texts from the current
    /// spectrum / shown columns and the math settings (cheap: re-run on
    /// every math change and drag, "the last spectrum is kept while
    /// dragging").
    pub(crate) fn sp_math(&mut self) {
        crate::prof::enter(crate::prof::FFT);
        let g = su::graph();
        let h = if self.view == View::DmmScope { 301 - su::COMBINED_TOP } else { 281 };
        let m = self.sp.math;
        self.sp.fft_view = None;
        self.sp.fft_hz = su::Txt::EMPTY;
        g.ma = [su::EMPTY; su::NCOL];
        if !m.on {
            crate::prof::exit(crate::prof::FFT);
            return;
        }
        let zr = 140 + m.off();
        let widen = |g: &mut su::Graph, j: usize, r: Option<i32>, prev: &mut Option<i32>| {
            g.ma[j] = match r {
                Some(r) => {
                    let (a, b) = prev.map_or((r, r), |p| (r.min(p), r.max(p)));
                    (su::trace_fy(h, a), su::trace_fy(h, b))
                }
                None => su::EMPTY,
            };
            *prev = r;
        };
        if m.mode != 5 {
            // ABS: |v| of the shown CH1 columns (cached rows -> volts with
            // the settings they were drawn with).
            let c = cache();
            let mv = su::VDIV_VAL[m.vdiv.min(21) as usize];
            let vr = if self.scope.wave_on() { 4.0 * self.scope.vdiv() / 141.0 } else { 4.0 * scope::VSTEPS[c.range.min(scope::VIDX_MAX)] * self.scope.s.probe / 141.0 };
            // (The CH1 columns are already widened: the bars touch.) The
            // drag / pinch preview's time axis; the volts stay.
            let (_, kx, hpos) = self.sp_view();
            for j in 0..su::NCOL {
                let (lo, hi) = preview_rows(c, &c.seg, preview_cols(c, j as i32, hpos, kx), 0, 1.0, 0.0);
                if !c.valid || lo > hi {
                    g.ma[j] = su::EMPTY;
                    continue;
                }
                let (va, vb) = ((140 + c.pos - hi as i32) as f32 * vr, (140 + c.pos - lo as i32) as f32 * vr);
                let top = va.abs().fmax(vb.abs());
                let bot = if va <= 0.0 && vb >= 0.0 { 0.0 } else { va.abs().min(vb.abs()) };
                let ra = (zr as f32 - top / mv * 35.0).fclamp(-30000.0, 30000.0) as i32;
                let rb = (zr as f32 - bot / mv * 35.0).fclamp(-30000.0, 30000.0) as i32;
                g.ma[j] = (su::trace_fy(h, ra), su::trace_fy(h, rb));
            }
            crate::prof::exit(crate::prof::FFT);
            return;
        }
        let f = fft();
        if f.bins < 2 {
            crate::prof::exit(crate::prof::FFT);
            return;
        }
        let opts = self.fft_hz_opts();
        let (hzd, full) = (opts[m.hz.min(3) as usize], opts[3]);
        if !(hzd > 0.0) {
            crate::prof::exit(crate::prof::FFT);
            return;
        }
        let half = 5.0 * hzd;
        let ctr = m.ctr.fclamp(half, half.fmax(10.0 * full - half));
        self.sp.math.ctr = ctr;
        let f0 = ctr - half;
        let px = hzd / su::DIV_W as f32;
        let ydiv_db = su::FFT_DB_VAL[m.db.min(12) as usize];
        let ydiv_v = su::VDIV_VAL[m.vdiv.min(21) as usize];
        let row = |db: f32| -> i32 {
            let r = if m.vrms { zr as f32 - crate::fft::db_to_v(db) / ydiv_v * 35.0 } else { zr as f32 - db / ydiv_db * 35.0 };
            r.fclamp(-30000.0, 30000.0) as i32
        };
        let mut prev = None;
        for j in 0..su::NCOL {
            let fa = f0 + j as f32 * px;
            let r = f.col_max(fa, fa + px).map(row);
            widen(g, j, r, &mut prev);
        }
        // Texts: centre (stock label), scales, peak.
        let mut b = su::Buf::new();
        su::fmt_hz(&mut b, ctr);
        self.sp.fft_hz = su::Txt::new(b.as_str());
        let mut y = su::Buf::new();
        if m.vrms {
            y.push(su::VDIV_LABELS[m.vdiv.min(21) as usize]).push("V/div");
        } else {
            y.push(su::FFT_DB[m.db.min(12) as usize]).push("/div");
        }
        let mut x = su::Buf::new();
        su::fmt_hz125(&mut x, hzd);
        x.push("/div");
        let mut pk = su::Buf::new();
        let mut at = None;
        match f.peak(f0, f0 + 10.0 * hzd) {
            Some((pf, pd)) => {
                su::fmt_hz(&mut pk, pf);
                pk.push(" ");
                if m.vrms {
                    su::fmt_v(&mut pk, crate::fft::db_to_v(pd), self.ch1_unit());
                } else {
                    let mut t = [0u8; 16];
                    pk.push(crate::dmm::format(&mut t, pd, if pd.abs() < 99.95 { 1 } else { 0 })).push("dBV");
                }
                at = Some((((pf - f0) / px) as i16, row(pd).clamp(-1000, 1000) as i16));
            }
            None => {
                pk.push("--");
            }
        }
        self.sp.fft_view = Some(su::FftAdd { ydiv: su::Txt::new(y.as_str()), xdiv: su::Txt::new(x.as_str()), peak: su::Txt::new(pk.as_str()), peak_at: at });
        crate::prof::exit(crate::prof::FFT);
    }

    /// A math setting changed: a new spectrum where the computation depends
    /// on it (`fresh`: on / mode / window; a stopped scope re-emits its
    /// stored record), the trace and texts again.
    pub(super) fn sp_math_changed(&mut self, fresh: bool) {
        if fresh {
            fft().clear();
            self.scope_invalidate();
        }
        self.sp_math();
    }
}
