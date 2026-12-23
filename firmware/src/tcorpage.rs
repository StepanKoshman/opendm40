//! Settings > Multimeter > Temp correction (owner 2026-12-18): the DMM
//! temperature correction on the meter itself, what the pult's TCOR window
//! sets over SCPI (dmm.rs `tc_*`, scpi.rs TCORrection). In the overlay
//! (region D, ovl.rs: only with a valid one; the Settings row toggles the
//! correction without it, as before).
//!
//! Page (480 x 320, the menu pages' colours):
//!   title bar  "< Back" | "Temp correction"
//!   top row    Correction ON / OFF | the correction's temperature now (NTC
//!              or HY3131, `Dmm::tc_temp`) | T0 (a tap: keypad; held: T0 =
//!              the temperature now)
//!   grid       3 x 6 cells, one per slot (dmm::TC_N): the 14 ranges' ppm / C
//!              and the 10 A shunt's Kf, tau f, Ks, tau s; a tap: keypad
//!              (signed). Held on a shunt cell: the 2026-11-29 measured set
//!              (Kf 18.7 ppm / A^2, tau f 27 s, Ks 1040 ppm, tau s 377 s).

use crate::lcd::{self, Color};
use crate::stockfont::{self as sf, rect, Rect};

const BG: Color = 0x10A3;
const TILE: Color = 0x2146;
const ACC: Color = 0x04FC;
const FG: Color = 0xF7BE;
const DIM: Color = 0x9CF3;

/// Slot names (dmm.rs TC_N order; the shunt's last), in the overlay.
fn name(i: usize) -> &'static str {
    match i {
        0 => crate::ovl_str!("60mV"),
        1 => crate::ovl_str!("600mV"),
        2 => crate::ovl_str!("6V"),
        3 => crate::ovl_str!("60V"),
        4 => crate::ovl_str!("600V"),
        5 => crate::ovl_str!("1000V"),
        6 => crate::ovl_str!("60\u{3a9}"),
        7 => crate::ovl_str!("600\u{3a9}"),
        8 => crate::ovl_str!("6k\u{3a9}"),
        9 => crate::ovl_str!("60k\u{3a9}"),
        10 => crate::ovl_str!("600k\u{3a9}"),
        11 => crate::ovl_str!("6M\u{3a9}"),
        12 => crate::ovl_str!("60M\u{3a9}"),
        13 => crate::ovl_str!("600M\u{3a9}"),
        14 => crate::ovl_str!("Kf"),
        15 => crate::ovl_str!("tau f"),
        16 => crate::ovl_str!("Ks"),
        _ => crate::ovl_str!("tau s"),
    }
}
/// The measured shunt set (pult "Значения по замеру 29.11.2026").
const SHUNT_DEF: [f32; 4] = [18.7, 27.0, 1040.0, 377.0];

const TOP_Y: i16 = 46;
const TOP_H: i16 = 34;
const ON_BTN: Rect = rect(8, TOP_Y, 128, TOP_H);
const T_NOW: Rect = rect(142, TOP_Y, 176, TOP_H);
const T0_BTN: Rect = rect(324, TOP_Y, 148, TOP_H);
const GRID_Y: i16 = 86;
const CELL_W: i16 = 152;
const CELL_H: i16 = 34;
const PITCH_X: i16 = 156;
const PITCH_Y: i16 = 38;

#[inline(never)] // size
fn cell(i: usize) -> Rect {
    rect(8 + PITCH_X * (i % 3) as i16, GRID_Y + PITCH_Y * (i / 3) as i16, CELL_W, CELL_H)
}

/// What a touch asks of the app.
pub enum Out {
    None,
    Back,
    /// The keypad for slot i (dmm::TC_N: T0).
    Edit(usize),
}

/// The whole page.
#[inline(never)] // region D
pub fn draw(d: &crate::dmm::Dmm, now: u64) {
    crate::ui::page_head(crate::ovl_str!("Temp correction"));
    lcd::fill_rect(0, crate::ui::PAGE_BAR_H as u16, lcd::W, lcd::H - crate::ui::PAGE_BAR_H as u16, BG);
    top(d, now);
    for i in 0..crate::dmm::TC_N {
        let r = cell(i);
        let sh = i >= crate::dmm::TC_SH;
        let c = if sh { 0x3186 } else { TILE };
        sf::rbox(r, 6, c, BG);
        sf::glyphs(sf::F14, rect(r.x + 8, r.y, 70, r.h), name(i), DIM, c, 1, 0);
        let mut t = [0u8; 16];
        let v = d.tc_coef(i);
        let s = crate::dmm::format(&mut t, v, if v.abs() >= 1000.0 { 0 } else { 1 });
        sf::glyphs(sf::TEXT22, rect(r.x + 70, r.y, r.w - 78, r.h), s, if v == 0.0 { DIM } else { FG }, c, 2, 0);
    }
}

/// The top row (also each second: the temperature).
#[inline(never)] // region D
pub fn top(d: &crate::dmm::Dmm, now: u64) {
    let on = d.tc_on;
    let c = if on { ACC } else { TILE };
    sf::rbox(ON_BTN, 6, c, BG);
    sf::glyphs(sf::TEXT22, ON_BTN, if on { crate::ovl_str!("ON") } else { crate::ovl_str!("OFF") }, FG, c, 8, 0);
    let mut b = crate::scope_ui::Txt::new(crate::ovl_str!("T "));
    let mut t = [0u8; 16];
    match d.tc_temp(now) {
        Some((v, _)) => {
            b.push(crate::dmm::format(&mut t, v, 1));
            b.push(if d.ntc(now).is_some() { crate::ovl_str!(" C NTC") } else { crate::ovl_str!(" C chip") });
        }
        None => b.push(crate::ovl_str!("-- C")),
    }
    lcd::fill_rect(T_NOW.x as u16, T_NOW.y as u16, T_NOW.w as u16, T_NOW.h as u16, BG);
    sf::glyphs(sf::TEXT22, T_NOW, b.as_str(), FG, BG, 8, 0);
    sf::rbox(T0_BTN, 6, TILE, BG);
    let mut b = crate::scope_ui::Txt::new(crate::ovl_str!("T0 "));
    b.push(crate::dmm::format(&mut t, d.tc_t0(), 1));
    sf::glyphs(sf::TEXT22, T0_BTN, b.as_str(), FG, TILE, 8, 0);
}

/// A tap (`long`: held) at (x, y).
#[inline(never)] // region D
pub fn touch(d: &mut crate::dmm::Dmm, x: u16, y: u16, long: bool, now: u64) -> Out {
    let (x, y) = (x as i16, y as i16);
    let hit = |r: Rect| x >= r.x - 2 && x < r.x + r.w + 2 && y >= r.y - 2 && y < r.y + r.h + 2;
    if y < crate::ui::PAGE_BAR_H {
        return if long { Out::None } else { Out::Back };
    }
    if hit(ON_BTN) && !long {
        d.tc_on = !d.tc_on;
        top(d, now);
        return Out::None;
    }
    if hit(T0_BTN) {
        if long {
            if let Some((t, _)) = d.tc_temp(now) {
                d.set_tc_t0(t);
                top(d, now);
            }
            return Out::None;
        }
        return Out::Edit(crate::dmm::TC_N);
    }
    for i in 0..crate::dmm::TC_N {
        if hit(cell(i)) {
            if long && i >= crate::dmm::TC_SH {
                for (k, &v) in SHUNT_DEF.iter().enumerate() {
                    d.set_tc_coef(crate::dmm::TC_SH + k, v);
                }
                draw(d, now);
                return Out::None;
            }
            return if long { Out::None } else { Out::Edit(i) };
        }
    }
    Out::None
}

/// The keypad's title and unit for slot `i` (TC_N: T0).
pub fn kp_labels(i: usize) -> (&'static str, &'static str) {
    match i {
        crate::dmm::TC_N => ("T0", "\u{2103}"),
        14 => (name(i), crate::ovl_str!("ppm/A2")),
        15 | 17 => (name(i), "s"),
        16 => (name(i), crate::ovl_str!("ppm")),
        _ => (name(i % crate::dmm::TC_N), crate::ovl_str!("ppm/\u{2103}")),
    }
}
