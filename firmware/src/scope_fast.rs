//! The scope engine's long record above PK_FS (methods of `Scope`,
//! scope.rs): a STOP, a Single sweep and DIGitize from 25 MS/s down pack the
//! samples while they come (packring.rs), up to ~106 000 of them. The DMA
//! fills a raw staging ring at the top of the record's memory and interrupts
//! at each half; the packed ring below it is a circular record as the raw
//! one (the comparator's, the software stream) or a linear one of `rec`
//! samples (GEN / CH2 / pulse / runt above STREAM_FS). 50 MS/s keeps the raw
//! ring (4 CPU cycles a sample: the packing takes 2.9 of them).
//!
//! The interrupt (DMA1 channel 4, IRQ 60, priority 2) runs below the AD2
//! stream's (1) and never while another record is taken: `start` arms it,
//! `halt` ends it. Its code is in region B. It checks that the DMA has not
//! lapped it (`lost`: the capture restarts at the next poll; after three
//! laps in a row as a raw one, `usable`), and that the main loop still polls
//! the scope: a capture nobody looks at for 2 s (the multimeter page with
//! both rails on) ends the same way instead of costing CPU time for ever.

use super::*;
use crate::packring::PackRing;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Highest rate packed on the way.
pub(super) const FAST_FS: u32 = 25_000_000;
/// Staging ring (samples): the interrupt may come half of it late, 82 us at
/// 12.5 MS/s and at 25 MS/s with the long one.
const STG_S: usize = 2048;
const STG_L: usize = 4096;
/// Not polled for this long (DWT cycles): stop.
const IDLE_CYC: u32 = 400_000_000;

const IRQN: u32 = 60;
const NVIC_ISER1: u32 = 0xE000_E104;
const NVIC_ICER1: u32 = 0xE000_E184;
const NVIC_ICPR1: u32 = 0xE000_E284;
const NVIC_IPR: u32 = 0xE000_E400;
const BIT: u32 = 1 << (IRQN - 32);

pub(super) struct Fast {
    p: PackRing,
    /// Staging ring (samples).
    s: u32,
    /// Cycles per sample.
    per: u32,
    /// DWT at the last `take`, at the last main-loop look; the cycles after
    /// which the DMA has lapped the samples not taken.
    last: u32,
    seen: u32,
    span: u32,
    lost: bool,
}

/// Shared by the interrupt and the main loop (which masks its line first).
#[link_section = ".sram_bss"]
static mut FAST: Fast = Fast { p: PackRing::NONE, s: 0, per: 0, last: 0, seen: 0, span: 0, lost: false };
/// DBG:HWTRIG:STAT?: captures ended by the DMA lapping the interrupt; the
/// most of the time it has that an interrupt took to its end (%).
static LAPS: AtomicU32 = AtomicU32::new(0);
static WORST: AtomicU32 = AtomicU32::new(0);
/// Laps in a row: from MAX_FAILS on the long records are raw ones (65 520
/// samples) until the timebase changes (`retry`), so a CPU too busy for the
/// packing does not restart a capture for ever.
static FAILS: AtomicU32 = AtomicU32::new(0);
const MAX_FAILS: u32 = 3;

/// The packing keeps up (as far as known).
#[inline(always)]
pub(super) fn usable() -> bool {
    FAILS.load(Relaxed) < MAX_FAILS
}

#[inline(always)]
pub(super) fn retry() {
    FAILS.store(0, Relaxed);
}

pub fn stats() -> [u32; 2] {
    [LAPS.load(Relaxed), WORST.load(Relaxed)]
}

pub fn reset_stats() {
    LAPS.store(0, Relaxed);
    WORST.store(0, Relaxed);
}

#[inline(always)]
fn f() -> &'static mut Fast {
    // SAFETY: the interrupt, or the main loop with its line masked / before
    // it is armed / after `halt`; no reference kept across calls.
    unsafe { &mut *core::ptr::addr_of_mut!(FAST) }
}

#[inline(always)]
fn cyc() -> u32 {
    unsafe { r32(DWT_CYCCNT) }
}

/// The staging ring's next slot.
#[inline(always)]
fn wr(s: u32) -> usize {
    (s - unsafe { r32(S4 + 0x04) } % (s + 1)) as usize % s as usize
}

/// What was written is done before what follows.
#[inline(always)]
fn sync() {
    #[cfg(target_os = "none")]
    // SAFETY: barriers only.
    unsafe {
        core::arch::asm!("dsb", "isb", options(nostack, preserves_flags))
    };
}

/// The main loop's turn at FAST.
#[inline(always)]
fn mask() {
    unsafe { w32(NVIC_ICER1, BIT) };
    sync();
}

/// The sample clock and the DMA off (from the interrupt).
#[inline(always)]
unsafe fn cut() {
    w32(TIM1, 0);
    w32(S4, 0);
}

/// Half a staging ring is in (HTIF / TCIF of the stream).
#[no_mangle]
#[link_section = ".text.scope_dma_irq"]
pub unsafe extern "C" fn scope_dma_irq() {
    let f = f();
    w32(HIFCR, 0x3D);
    let c = cyc();
    let k = f.p.take(wr(f.s)) as u32;
    // The oldest of these samples was written just after `last`; the DMA
    // is back at its slot one ring (`span`) later, and at each next one a
    // sample period after that. They are read faster than they come (at most
    // half a period each), so only the time to the first one counts, and
    // what an interrupt above this one (or a slow bus) took in between.
    let slow = cyc().wrapping_sub(c).saturating_sub(k * f.per / 2);
    let t = c.wrapping_sub(f.last) + slow;
    let lapped = t >= f.span;
    // (One writer: no read-modify-write.)
    WORST.store(WORST.load(Relaxed).max(t / (f.span / 100)), Relaxed);
    f.last = c;
    if lapped || c.wrapping_sub(f.seen) >= IDLE_CYC {
        f.lost = true;
        LAPS.store(LAPS.load(Relaxed) + lapped as u32, Relaxed);
        FAILS.store(FAILS.load(Relaxed) + lapped as u32, Relaxed);
        cut();
    } else if f.p.full() {
        cut();
    }
    // The flag clear reaches the DMA before the return (no second entry).
    sync();
}

/// The packed ring's samples with `top` slots of memory at rate `fs`.
pub(super) fn size(top: usize, fs: u32) -> (usize, usize) {
    let s = if fs > 12_500_000 { STG_L } else { STG_S };
    (s, (top - s) * 2 / 20 * 16)
}

impl Scope {
    /// Set the packing up for the capture `start` is about to begin: `lim`
    /// samples (linear) or u64::MAX. The staging ring: (address, samples).
    pub(super) fn fast_arm(&mut self, fs: u32, lim: u64) -> (u32, u32) {
        let top = capn();
        let (s, cap) = size(top, fs);
        let stg = crate::recmem::at(top - s);
        mask();
        let f = f();
        // SAFETY: both in the scope's part of the memory below `top`, apart
        // (`size`); nothing else writes there while it captures.
        f.p = unsafe { PackRing::new(stg, s, base(), cap, lim) };
        f.s = s as u32;
        // Less a little: the slots the DMA writes while the last block is
        // read.
        f.per = crate::clock::HCLK_HZ / fs;
        f.span = (s as u32 - 64) * f.per;
        f.lost = false;
        (f.last, f.seen) = (cyc(), cyc());
        unsafe {
            w32(NVIC_ICPR1, BIT);
            core::ptr::write_volatile((NVIC_IPR + IRQN) as *mut u8, 2 << 4);
        }
        (stg as u32, s as u32)
    }

    /// The DMA and the clock run from here on: take the interrupts.
    pub(super) fn fast_go(&self) {
        let f = f();
        (f.last, f.seen) = (cyc(), cyc());
        unsafe { w32(NVIC_ISER1, BIT) };
    }

    /// Samples packed so far; what has come since the last interrupt first.
    /// None: the capture was cut off (`LOST`).
    pub(super) fn fast_n(&mut self) -> Option<u64> {
        mask();
        let f = f();
        let run = unsafe { r32(S4) } & 1 != 0 && !f.lost;
        if run {
            let c = cyc();
            f.p.take(wr(f.s));
            (f.last, f.seen) = (c, c);
            if f.p.full() {
                unsafe { cut() };
            }
        }
        let n = (!f.lost).then(|| f.p.n());
        if run {
            // (Read before the interrupt may come again.)
            core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
            unsafe { w32(NVIC_ISER1, BIT) };
        }
        n
    }

    /// After the DMA has stopped (`halt`): the rest of the staging ring.
    pub(super) fn fast_end(&mut self) {
        mask();
        let f = f();
        if !f.lost {
            f.p.finish(wr(f.s));
            retry();
        }
        unsafe {
            w32(HIFCR, 0x3D);
            w32(NVIC_ICPR1, BIT);
        }
    }
}
