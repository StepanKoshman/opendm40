//! DBG:MUX: the scope's gain multiplexer (4051, select PB15 / PD12 / PD13) at
//! positions the stock firmware never uses (owner 2026-12-22: is there a real
//! gain above x20?). The stock ladder takes codes 1, 2, 3, 5, 6, 7 (scope.rs
//! GPIO_ROW, PB15 = bit 2); 0 and 4 are unknown. Region D: only by hand.

use crate::mmio::{r32, w32};
use crate::scpi::Scpi;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

const GPIOB: u32 = 0x4002_0400;
const GPIOC: u32 = 0x4002_0800;
const GPIOD: u32 = 0x4002_0C00;
const TIM3_CCR3: u32 = 0x4000_043C;
const TIM8_CR1: u32 = 0x4001_0400;
const DWT_CYCCNT: u32 = 0xE000_1004;

/// The code held by DBG:MUX <n>, 0xFF none.
static FORCE: AtomicU8 = AtomicU8::new(0xFF);

/// scope.rs `apply`: the front-end row {PC13, PB15, PD12, PD13} to set.
#[inline(always)]
pub fn row(g: [u8; 4]) -> [u8; 4] {
    let f = FORCE.load(Relaxed);
    if f > 7 { g } else { [g[0], f >> 2 & 1, f >> 1 & 1, f & 1] }
}

#[cfg_attr(target_os = "none", link_section = ".text.ovl.mux")]
fn select(c: u32) {
    let bit = |n: u32, on: u32| if on != 0 { 1 << n } else { 1 << (n + 16) };
    unsafe {
        w32(GPIOB + 0x18, bit(15, c & 4));
        w32(GPIOD + 0x18, bit(12, c & 2) | bit(13, c & 1));
    }
}

#[cfg_attr(target_os = "none", link_section = ".text.ovl.mux")]
fn selected() -> u32 {
    unsafe { (r32(GPIOB + 0x14) >> 15 & 1) << 2 | (r32(GPIOD + 0x14) >> 12 & 1) << 1 | r32(GPIOD + 0x14) >> 13 & 1 }
}

/// DBG:MUX <0..7>: hold this code on every V/div step; anything else: off.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.ovl.mux")]
pub fn set(a: &[u8]) {
    match a {
        [c @ b'0'..=b'7'] => {
            FORCE.store(c - b'0', Relaxed);
            select((c - b'0') as u32);
        }
        // The pins of the range come back with the next V/div step.
        _ => FORCE.store(0xFF, Relaxed),
    }
}

/// Read the ADC's pins for `cyc` cycles: the 1 %, 50 % and 99 % points.
#[cfg_attr(target_os = "none", link_section = ".text.ovl.mux")]
fn measure(cyc: u32) -> [u32; 3] {
    let mut h = [0u16; 1024];
    let mut n = 0u32;
    let t0 = unsafe { r32(DWT_CYCCNT) };
    while unsafe { r32(DWT_CYCCNT) }.wrapping_sub(t0) < cyc && n < 60_000 {
        h[(unsafe { r32(GPIOB + 0x10) } & 1023) as usize] += 1;
        n += 1;
        crate::mmio::spin(20);
    }
    let mut out = [0; 3];
    for (o, p) in out.iter_mut().zip([1, 50, 99]) {
        let mut s = 0u32;
        for (i, &k) in h.iter().enumerate() {
            s += k as u32;
            if s * 100 >= n * p {
                *o = i as u32;
                break;
            }
        }
    }
    out
}

/// DBG:MUX?: `<code now>` then, for the codes 6 (the stock's x20), 4 and 0,
/// at 5 positions of the offset PWM: `;<code>,<CCR>,<1 %>,<50 %>,<99 %>` in
/// ADC codes over 10 ms. Blocks ~0.8 s. `OFF`: the scope is not running.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.ovl.mux")]
pub fn probe(s: &mut Scpi) {
    s.len = 0;
    if unsafe { r32(GPIOC + 0x14) } >> 4 & 1 == 0 || unsafe { r32(TIM8_CR1) } & 1 == 0 {
        s.put_bytes(b"OFF");
        return;
    }
    let (c0, ccr0) = (selected(), unsafe { r32(TIM3_CCR3) });
    s.put_u32(c0);
    for c in [6, 4, 0] {
        select(c);
        for d in [6000, 8000, 10_000, 12_000, 14_000] {
            unsafe { w32(TIM3_CCR3, (ccr0 + d).saturating_sub(10_000).min(20_000)) };
            crate::clock::delay_us(40_000);
            crate::wdt::kick_if_feeding();
            let m = measure(2_000_000);
            s.put_bytes(b";");
            s.put_u32(c);
            for v in [(ccr0 + d).saturating_sub(10_000).min(20_000), m[0], m[1], m[2]] {
                s.put_bytes(b",");
                s.put_u32(v);
            }
        }
    }
    select(c0);
    unsafe { w32(TIM3_CCR3, ccr0) };
}
