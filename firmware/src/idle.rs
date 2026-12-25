//! The core sleeps when a main-loop pass had nothing to do (owner 2026-12-23:
//! longer on the battery). On the multimeter page the loop made 66 000 empty
//! passes a second. Now a pass shorter than `SHORT` ends in WFI until TIM9
//! (GD32 TIMER8), `NAP_US` later, or the USB core has something for the
//! driver. A pass that drew, read the chip or moved a disk block is longer,
//! and the next one follows at once, so work never waits for the timer.
//! The datasheet's typical supply current at 200 MHz: 37 mA running, 19 mA
//! asleep (the peripherals' clocks off in both).
//!
//! No interrupt is taken for it: the wake lines are enabled with PRIMASK set
//! and disabled again before it is cleared (guard.rs: two lines, the hang
//! timer and the AD2 stream). Never while that stream runs.
//!
//! **Time.** Everything here counts the DWT's CYCCNT, which may stand still
//! in sleep (it counts the core's clock). SysTick goes on: it runs free over
//! 2^24 counts of the same 200 MHz, so CYCCNT's low 24 bits stay a constant
//! away from it. After a sleep CYCCNT is put where that says; nothing adds up
//! over the sleeps, and a core whose CYCCNT ran on is left alone.

use crate::mmio::{modify32, r32, w32};

const DWT_CYCCNT: u32 = 0xE000_1004;
const SYST_CSR: u32 = 0xE000_E010;
const SYST_RVR: u32 = 0xE000_E014;
const SYST_CVR: u32 = 0xE000_E018;
const NVIC_ISER: u32 = 0xE000_E100;
const NVIC_ICER: u32 = 0xE000_E180;
const NVIC_ICPR: u32 = 0xE000_E280;
const TIM9: u32 = 0x4001_4000;
const TIM9_SR: u32 = TIM9 + 0x10;
/// TIM9's line and the USB core's (register 0, register 2).
const LINE_TIM9: u32 = 1 << 24;
const LINE_USB: u32 = 1 << (67 - 64);
/// The longest sleep. Touch is read every 10 ms, the multimeter every 5 ms.
const NAP_US: u32 = 1000;
/// A pass this short (cycles, 60 us) had nothing to do; an empty one takes
/// ~15 us in the emulator.
const SHORT: u32 = 12_000;
/// A flash write this recent (ms): its job polls the chip every pass.
const DISK_MS: u64 = 50;
const M24: u32 = 0xFF_FFFF;

pub struct Idle {
    pub on: bool,
    /// CYCCNT - SysTick (counting up), modulo 2^24.
    k: u32,
    writes: u32,
    disk_t: u64,
    /// This second: sleeps, cycles asleep; since when (ms). The last one's.
    n: u32,
    cyc: u32,
    t0: u64,
    pub shown: (u32, u32),
    /// Largest correction of CYCCNT (cycles): 0 = it runs on in sleep.
    pub fix: u32,
}

// Keep WFI opt-in until its CYCCNT/SysTick correction is confirmed on the
// instrument. A wrong correction makes every UI timer jump after wake.
static mut S: Idle = Idle { on: false, k: 0, writes: 0, disk_t: 0, n: 0, cyc: 0, t0: 0, shown: (0, 0), fix: 0 };

pub fn st() -> &'static mut Idle {
    // Main loop only.
    unsafe { &mut *core::ptr::addr_of_mut!(S) }
}

/// SysTick as an up counter.
#[inline(always)]
fn tick() -> u32 {
    M24 - (unsafe { r32(SYST_CVR) } & M24)
}

/// Before the main loop (after `Clock::new` zeroed CYCCNT).
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
pub fn init() {
    unsafe {
        w32(SYST_RVR, M24);
        w32(SYST_CVR, 0);
        w32(SYST_CSR, 1 << 2 | 1); // the core's clock, no exception
        modify32(0x4002_3844, 0, 1 << 16); // RCU_APB2EN TIMER8
        let _ = r32(0x4002_3844);
        w32(TIM9 + 0x28, 199); // 1 us
        w32(TIM9 + 0x2C, NAP_US - 1);
        w32(TIM9 + 0x0C, 1); // UIE
        w32(0xE000_ED10, 0); // SCR: sleep, not deep sleep
    }
    st().k = unsafe { r32(DWT_CYCCNT) }.wrapping_sub(tick()) & M24;
}

/// The end of a pass that began at CYCCNT `t`. `free`: nothing runs that
/// counts on being polled at once (main.rs).
#[inline(never)]
pub fn nap(t: u32, now: u64, free: bool) {
    let s = st();
    if now >= s.t0 + 1000 {
        s.shown = (s.n, s.cyc / (crate::clock::HCLK_HZ / 1000));
        (s.n, s.cyc, s.t0) = (0, 0, now);
    }
    let w = crate::msc::FLASH_WRITES.load(core::sync::atomic::Ordering::Relaxed);
    if w != s.writes {
        (s.writes, s.disk_t) = (w, now);
    }
    if !s.on || !free || now < s.disk_t + DISK_MS || unsafe { r32(DWT_CYCCNT) }.wrapping_sub(t) > SHORT {
        return;
    }
    unsafe {
        #[cfg(target_os = "none")]
        core::arch::asm!("cpsid i", options(nomem, nostack, preserves_flags));
        w32(TIM9, 1 << 3 | 1 << 2); // OPM, URS
        w32(TIM9 + 0x14, 1); // UG: the count and the prescaler from 0
        w32(TIM9_SR, 0);
        w32(NVIC_ICPR, LINE_TIM9);
        w32(NVIC_ICPR + 8, LINE_USB);
        w32(NVIC_ISER, LINE_TIM9);
        w32(NVIC_ISER + 8, LINE_USB);
        w32(TIM9, 1 << 3 | 1 << 2 | 1);
        let c0 = r32(DWT_CYCCNT);
        #[cfg(target_os = "none")]
        core::arch::asm!("dsb", "wfi", "isb", options(nostack, preserves_flags));
        let c = r32(DWT_CYCCNT);
        // Where CYCCNT is by SysTick: at most 2^24 counts (84 ms) after c0.
        let c1 = c0.wrapping_add(tick().wrapping_add(s.k).wrapping_sub(c0) & M24);
        let off = c1.wrapping_sub(c);
        // (The two reads are a few cycles apart.)
        // Only move CYCCNT forward. A backward write would look like a full
        // 32-bit wrap to Clock::now_ms and add about 21.5 s at once.
        if (off as i32) > 128 {
            w32(DWT_CYCCNT, c1);
            s.fix = s.fix.max(off);
        }
        s.n += 1;
        s.cyc = s.cyc.wrapping_add(c1.wrapping_sub(c0));
        w32(TIM9, 0);
        w32(NVIC_ICER, LINE_TIM9);
        w32(NVIC_ICER + 8, LINE_USB);
        w32(TIM9_SR, 0);
        w32(NVIC_ICPR, LINE_TIM9);
        #[cfg(target_os = "none")]
        core::arch::asm!("dsb", "isb", "cpsie i", options(nostack, preserves_flags));
    }
}

/// DBG:SLEEP?: on, sleeps in the last second, ms asleep of it, the largest
/// correction of the cycle counter.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
pub fn put(sc: &mut crate::scpi::Scpi) {
    let s = st();
    for (i, v) in [s.on as u32, s.shown.0, s.shown.1, s.fix].into_iter().enumerate() {
        if i > 0 {
            sc.put_bytes(b",");
        }
        sc.put_u32(v);
    }
}
