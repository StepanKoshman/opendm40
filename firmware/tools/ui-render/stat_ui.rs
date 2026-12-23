//! The statistics boxes on the graph (src/ui_stat.rs): random steps of
//! traces, phosphor, cursors, tabs and values with every box shown; after
//! each step the screen updated from the last one equals a fresh draw
//! (only what changed under a box is painted, not the box). The widest
//! texts of every item fit a box.
use super::*;
use scope_ui::NCOL;

struct Rng(u32);

impl Rng {
    fn n(&mut self, n: u32) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 4) % n
    }
}

/// A trace over the graph's height: a sine, noise, a square wave or none.
fn trace(r: &mut Rng, h: i16) -> [(i16, i16); NCOL] {
    let mut out = [scope_ui::EMPTY; NCOL];
    let (kind, ph, per) = (r.n(5), r.n(400) as f32, 20.0 + r.n(400) as f32);
    let hf = h as f32;
    for (i, o) in out.iter_mut().enumerate() {
        let p = (i as f32 + ph) / per;
        let y = match kind {
            0 | 1 => hf * (0.5 + 0.55 * (p * core::f32::consts::TAU).sin()),
            2 => hf * 0.85 + r.n(20) as f32,
            3 => hf * if p.fract() < 0.5 { 0.1 } else { 0.9 },
            _ => continue,
        };
        let (a, b) = (y as i16, y as i16 + r.n(6) as i16);
        let edge = kind == 3 && (p.fract() < 1.0 / per || (p.fract() - 0.5).abs() < 0.5 / per);
        *o = if edge { (h / 10, h * 9 / 10) } else { (a.clamp(1, h - 2), b.clamp(1, h - 2)) };
    }
    out
}

/// Every item's texts over its range fit a box (`TXT_MAX`).
fn widths(ck: &mut Checker) {
    let mut max = (0, String::new());
    for id in 0..crate::scope_meas::N as u8 {
        for e in -7..7 {
            for k in 1..200 {
                let v = (if k & 1 == 0 { 1.0f32 } else { -1.0 }) * k as f32 * 0.0505 * 10f32.powi(e);
                let mut b = [0u8; 24];
                let t = crate::scope_meas::format_unit(&mut b, id, v, k & 2 == 0);
                let lim = [("%", 100.0), ("deg", 180.0), ("dB", 180.0), ("s", 1e3), ("V", 9.9e5), ("A", 9.9e5)];
                if lim.iter().any(|&(u, m)| t.ends_with(u) && v.abs() > m) {
                    continue;
                }
                let t = format!("Max {}", t.split(':').nth(1).unwrap_or(""));
                let w = stockfont::text_width(stockfont::SC_F12, &t, 0);
                if w > max.0 {
                    max = (w, t);
                }
            }
        }
    }
    println!("stat: widest text {} px ({:?})", max.0, max.1);
    if max.0 > scope_ui::STAT_TXT_MAX {
        ck.fail("stat/widths", format!("{:?} is {} px wide, a box holds {}", max.1, max.0, scope_ui::STAT_TXT_MAX));
    }
}

pub fn run(ck: &mut Checker, out: &str) {
    widths(ck);
    let base = &stock::scenes()[0];
    for v in 0..8u32 {
        let (wide, combined, dpo) = (v & 1 != 0, v & 2 != 0, (v >> 2) as u8);
        scope_ui::set_wide(wide);
        let mut m = base.m;
        m.combined = combined;
        let h = m.frame_h();
        let mut r = Rng(0x51a7_0001 + 977 * v);
        crate::scope_dpo::clear();
        crate::scope_dpo::discard();
        let fresh = |m: &scope_ui::Model| {
            host::reset(0);
            scope_ui::invalidate();
            scope_ui::update(m);
            scope_ui::cells(m, &base.cells);
        };
        stock::load(base);
        scope_ui::graph().dpo = dpo;
        fresh(&m);
        for k in 0..5u8 {
            crate::scope_stat::toggle(k, 20);
        }
        let mut bad = 0;
        for step in 0..60u32 {
            let g = scope_ui::graph();
            match r.n(4) {
                0 => g.c2 = trace(&mut r, h),
                1 => g.gn = trace(&mut r, h),
                2 => g.ma = trace(&mut r, h),
                _ => g.ps = trace(&mut r, h),
            }
            if dpo == 0 {
                g.tr = trace(&mut r, h);
            } else {
                g.dpo = 1;
                crate::scope_dpo::frame(&trace(&mut r, h), h, step * 40, 300);
            }
            match r.n(9) {
                0 => m.xcur = if m.xcur.is_some() { None } else { Some([r.n(390) as i16, r.n(390) as i16]) },
                1 => m.ycur = if m.ycur.is_some() { None } else { Some([200 + r.n(70) as i16, r.n(270) as i16]) },
                2 => m.cur_tab = r.n(3) as u8,
                3 => m.tabs = r.n(16) as u8,
                4 => {
                    m.guide = !m.guide;
                    m.trig_row = r.n(270) as i16;
                    m.trig_px = r.n(390) as i16;
                }
                5 => m.grid = 20 + r.n(60) as u8,
                6 => crate::scope_stat::toggle(r.n(5) as u8, 20),
                _ => {}
            }
            for k in 0..5 {
                if r.n(3) == 0 {
                    let x = r.n(2000) as f32 / 10.0 - 100.0;
                    crate::scope_stat::push(k, x, &|b: &mut [u8; 24], x: f32| {
                        let n = crate::scope_meas::format(b, 20, x).len();
                        let p = b[..n].iter().position(|&c| c == b':').map_or(0, |p| p + 1);
                        b.copy_within(p..n, 0);
                        n - p
                    });
                }
            }
            scope_ui::update(&m);
            scope_ui::cells(&m, &base.cells);
            let inc = emu().fb.clone();
            fresh(&m);
            if inc != emu().fb && bad == 0 {
                bad = step + 1;
                save(out, &format!("stat-{v}-fresh"));
                ck.same_as(&format!("stat/{v}/step{step}"), &inc);
            }
        }
        println!("stat/{v}: 60 steps, {}", if bad == 0 { "all equal a fresh draw".into() } else { format!("differs from step {}", bad - 1) });
        save(out, &format!("stat-{v}"));
        crate::scope_stat::off_all();
        scope_ui::graph().dpo = 0;
        scope_ui::graph().clear();
        fresh(&m);
    }
    crate::scope_dpo::clear();
    crate::scope_dpo::discard();
    scope_ui::set_wide(false);
}
