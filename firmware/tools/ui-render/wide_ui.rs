//! The wide graph (scope_ui::set_wide, owner 2026-11-07): the right panel
//! hidden, the 10 divisions stretched over the screen. Per scene: the
//! screen (wide-*.ppm), a fresh draw is the layout's own (replica), an
//! update after a trace change equals a fresh draw of the new rows, the
//! frame's right line at x 479, no panel pixel left; then the panel back.
use super::*;

pub fn run(ck: &mut Checker, out: &str) {
    let all = stock::scenes();
    for name in ["st01-default-td", "st03-auto-square", "st06-xcursors", "st07-ycursors"] {
        let Some(sc) = all.iter().find(|s| s.name == name) else {
            ck.fail("wide", format!("no scene {name}"));
            continue;
        };
        scope_ui::set_wide(true);
        stock::draw(sc);
        let scene = format!("wide/{name}");
        ck.check_replica(&scene);
        save(out, &format!("wide-{name}"));
        // The frame's right line and the former panel area.
        let fb = &emu().fb;
        let top = sc.m.top() as usize;
        let edge = (top + 1..top + sc.m.frame_h() as usize - 1).filter(|&y| fb[y * W + 479] == scope_ui::C_FRAME).count();
        let bar = (top + 2..300).filter(|&y| fb[y * W + 470] == scope_ui::C_BAR).count();
        if edge < (sc.m.frame_h() as usize).saturating_sub(30) || bar > 0 {
            ck.fail(&scene, format!("frame at x 479: {edge} rows; panel colour at x 470: {bar} rows"));
        }
        // An update after the trace moved = a fresh draw of the moved one.
        let g = scope_ui::graph();
        for r in g.tr.iter_mut() {
            if r.0 <= r.1 {
                *r = (r.0 + 9, r.1 + 9);
            }
        }
        let moved = g.tr;
        scope_ui::update(&sc.m);
        let inc = emu().fb.clone();
        host::reset(0);
        scope_ui::invalidate();
        stock::load(sc);
        scope_ui::graph().tr = moved;
        scope_ui::update(&sc.m);
        scope_ui::cells(&sc.m, &sc.cells);
        ck.same_as(&format!("{scene}/update"), &inc);
        println!("{scene}: frame rows at x 479 {edge}");
    }
    // The phosphor on the wide graph: its cells two px wide where the
    // column is.
    scope_ui::set_wide(false);
    let sc = &all[0];
    scope_ui::set_wide(true);
    stock::draw(sc);
    save(out, "wide-st01-panel-check");
    scope_ui::set_wide(false);
    stock::draw(sc);
    let fb = &emu().fb;
    let panel = (40..280).filter(|&y| fb[y * W + 470] != scope_ui::C_FILL).count();
    if panel == 0 {
        ck.fail("wide/back", "the panel did not come back".into());
    }
    // The combined view, panel hidden (owner 2026-12-05): the meter strip
    // and the graph over the whole width.
    let cases = strip_cases();
    scope_ui::set_wide(true);
    for (i, (name, r, label)) in cases.iter().enumerate() {
        combined(r, *label, 0, 0, false, false, false, if i % 3 == 1 { "10.00MHz" } else { "" });
        if matches!(i, 0 | 1 | 4) {
            save(out, &format!("wide-combined-{i}-{name}"));
        }
        // Nothing of the strip beyond the screen, the ring at x 479.
        let fb = &emu().fb;
        let ring = (25..70).filter(|&y| fb[y * W + 479] == scope_ui::C_FRAME || fb[y * W + 479] == 0xc9a0).count();
        if ring < 40 {
            ck.fail(&format!("wide/combined/{name}"), format!("strip ring at x 479: {ring} rows"));
        }
    }
    // Inter-channel items (owner 2026-12-18): the widest texts, CH2 / REF
    // marks, in the normal and the wide bar.
    {
        let sc = all.iter().find(|s| s.name == "st03-auto-square").unwrap();
        for wide in [false, true] {
            scope_ui::set_wide(wide);
            host::reset(0);
            scope_ui::invalidate();
            stock::load(sc);
            scope_ui::update(&sc.m);
            let mut b = [[0u8; 24]; 4];
            let vals = [(20u8, -179.9f32), (21, -444.4e-6), (22, -44.4), (20, 12.3)];
            let mut t: Vec<String> = vec![];
            for (k, (id, v)) in vals.iter().enumerate() {
                let f = crate::scope_meas::format(&mut b[k], *id, *v).to_string();
                let mark = if k == 1 { scope_ui::CELL_REF } else { scope_ui::CELL_CH2 };
                t.push(format!("{}{}", mark as char, f));
            }
            let tr: Vec<&str> = t.iter().map(|s| s.as_str()).collect();
            scope_ui::cells(&sc.m, &tr);
            save(out, &format!("meas-inter-{}", wide as u8));
            // Statistics boxes over cells 1 and 2 at once (scope_stat.rs),
            // traces seen through them.
            crate::scope_stat::toggle(1, 21);
            crate::scope_stat::toggle(2, 20);
            for (k, id, vs) in [(1usize, 21u8, [-444.4e-6f32, -12.0e-6, 3.5e-6]), (2, 20, [12.5f32, 13.0, 11.75])] {
                for v in vs {
                    crate::scope_stat::push(k, v, &|b: &mut [u8; 24], x: f32| {
                        let n = crate::scope_meas::format(b, id, x).len();
                        let p = b[..n].iter().position(|&c| c == b':').map_or(0, |p| p + 1);
                        b.copy_within(p..n, 0);
                        n - p
                    });
                }
            }
            scope_ui::update(&sc.m);
            save(out, &format!("meas-stat-{}", wide as u8));
            crate::scope_stat::off_all();
            scope_ui::update(&sc.m);
        }
        scope_ui::set_wide(false);
    }
    // Settings > Multimeter > Temp correction (tcorpage.rs): every slot
    // at its widest, the page.
    {
        let mut d = crate::dmm::Dmm::new();
        d.tc_on = true;
        for i in 0..crate::dmm::TC_N {
            d.set_tc_coef(i, if i % 3 == 0 { -2999.9 } else if i % 3 == 1 { -45.0 } else { 0.0 });
        }
        host::reset(0);
        crate::tcorpage::draw(&d, 0);
        save(out, "tcor-page");
    }
    // The cursor tab hidden (owner 2026-12-05): an update from the shown
    // tab equals a fresh draw without it, narrow and wide, both views.
    for wide in [false, true] {
        for combined in [false, true] {
            let sc = all.iter().find(|s| s.name == "st03-auto-square").unwrap();
            scope_ui::set_wide(wide);
            let mut m = sc.m;
            m.combined = combined;
            let fresh = |m: &scope_ui::Model| {
                host::reset(0);
                scope_ui::invalidate();
                stock::load(sc);
                scope_ui::update(m);
                scope_ui::cells(m, &sc.cells);
            };
            m.cur_tab = scope_ui::CUR_OFF;
            fresh(&m);
            m.cur_tab = 0;
            scope_ui::update(&m);
            let inc = emu().fb.clone();
            fresh(&m);
            ck.same_as(&format!("wide/cur-hide/{}/{}", wide as u8, combined as u8), &inc);
        }
    }
    scope_ui::set_wide(true);
    let (_, r, label) = &cases[0];
    combined(r, *label, 0, 0, false, false, true, "");
    save(out, "wide-combined-band");
    scope_ui::set_wide(false);
}
