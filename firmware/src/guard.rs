//! Guards that turn a silent failure into a fault record (fault.rs).
//!
//! **Hang timer.** TIM4 (GD32 TIMER3, IRQ 30, else unused) counts up from the
//! last `wdt::kick`; at HANG_MS its interrupt goes to `default_handler`, which
//! records where the main loop is stuck and resets. It never fires in a
//! running firmware, so it adds no concurrency: a kick is one more store. The
//! FWDGT (16..20 s) still covers the start-up before `init`, a stuck clock
//! and a hang with the interrupts masked.
//!
//! For it PRIMASK is clear from `init` on. The NVIC has two lines: this one
//! (always, priority 0) and the AD2 stream ISR (hy3131.rs `stream`, only while
//! the stream runs, priority 1: a loop in the ISR is recorded too).
//!
//! **MPU.** 0x00000000..0x07FFFFFF (the boot alias: nothing of ours is
//! linked there) has no access: a null pointer faults instead of reading the
//! bootloader's bytes. The first whole KiB above .bss is read-only: a stack
//! that grew into the variables faults at the first push. The backup SRAM
//! (`.bkp_bss` buffers) is Normal memory instead of Device: an unaligned load
//! or store there, which the compiler is free to use, would fault. The rest
//! keeps the default map; the fault handler runs without the MPU (HFNMIENA = 0).

use crate::mmio::{modify32, r32, w32};

const TIM4: u32 = 0x4000_0800;
const CR1: u32 = TIM4;
const DIER: u32 = TIM4 + 0x0C;
const SR: u32 = TIM4 + 0x10;
const EGR: u32 = TIM4 + 0x14;
const CNT: u32 = TIM4 + 0x24;
/// The interrupt's exception number (IPSR) in a fault record.
pub const EXC: u32 = 16 + IRQN;
const IRQN: u32 = 30;
const NVIC_ISER0: u32 = 0xE000_E100;
/// Longer than any stretch without a kick, well below the FWDGT.
const HANG_MS: u32 = 10_000;

/// `wdt::kick`.
#[inline(always)]
pub fn alive() {
    unsafe { w32(CNT, 0) };
}

/// Stop or start the timer (wdt.rs `set_feeding`: DBG:RELEASE stops the
/// kicks on purpose).
pub fn run(on: bool) {
    unsafe {
        w32(CNT, 0);
        w32(CR1, 1 << 2 | on as u32); // URS, CEN
    }
}

/// The NVIC line (also after hy3131.rs `stream::start` cleared them all).
#[inline(always)]
pub fn line_on() {
    unsafe { w32(NVIC_ISER0, 1 << IRQN) };
}

/// Interrupts on: only the lines above can be taken.
#[inline(always)]
pub fn unmask() {
    #[cfg(target_os = "none")]
    unsafe {
        core::arch::asm!("cpsie i", options(nomem, nostack, preserves_flags))
    };
}

/// native.rs `start`, after the RAM set-up (the stack is painted by then).
#[cfg(target_os = "none")]
#[inline(never)]
#[link_section = ".text.tcor_cold"]
pub fn init() {
    extern "C" {
        static __bss_end: u8;
    }
    unsafe {
        // The timer: 200 MHz / 65536.
        modify32(0x4002_3840, 0, 1 << 2); // RCU_APB1EN TIMER3
        let _ = r32(0x4002_3840);
        w32(CR1, 1 << 2);
        w32(TIM4 + 0x28, 0xFFFF);
        w32(TIM4 + 0x2C, HANG_MS * (200_000_000 / 65536 / 8) / 125);
        w32(EGR, 1);
        w32(SR, 0);
        w32(DIER, 1);
        // The FS-loader may have left lines enabled or pending.
        w32(0xE000_E010, 0); // SysTick off
        w32(0xE000_ED04, 1 << 25 | 1 << 27); // its and PendSV's pending bits
        for k in 0..8 {
            w32(0xE000_E180 + 4 * k, !0); // ICER
            w32(0xE000_E280 + 4 * k, !0); // ICPR
        }
        core::ptr::write_volatile((0xE000_E400 + IRQN) as *mut u8, 0);
        // The MPU.
        const RBAR: u32 = 0xE000_ED9C;
        const RASR: u32 = 0xE000_EDA0;
        const XN: u32 = 1 << 28;
        const C: u32 = 1 << 17;
        w32(0xE000_ED94, 0);
        // VALID + the region number in RBAR; 2^27 bytes, no access.
        w32(RBAR, 1 << 4);
        w32(RASR, XN | C | 26 << 1 | 1);
        // 2^10 bytes, read only (the high-water scan reads the paint).
        let g = (core::ptr::addr_of!(__bss_end) as u32).next_multiple_of(1024);
        w32(RBAR, g | 1 << 4 | 1);
        w32(RASR, XN | 5 << 24 | C | 9 << 1 | 1);
        // 2^12 bytes of backup SRAM: read / write, Normal, not cacheable.
        w32(RBAR, 0x4002_4000 | 1 << 4 | 2);
        w32(RASR, XN | 3 << 24 | 1 << 19 | 11 << 1 | 1);
        w32(0xE000_ED94, 1 << 2 | 1); // PRIVDEFENA, ENABLE
        core::arch::asm!("dsb", "isb", options(nostack, preserves_flags));
    }
    run(true);
    line_on();
    unmask();
}
