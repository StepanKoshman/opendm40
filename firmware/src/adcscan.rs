//! The scope's converter above 50 MS/s (methods of `Scope`, scope.rs; owner
//! 2026-12-23). The 3PA1030 is rated 50 MS/s and is clocked by TIM8; TIM1
//! requests one DMA transfer of its ten pins a sample. With 3 ticks of the
//! 200 MHz timer clock a sample (66.7 MS/s) there is no slack left: which
//! tick the pins are read in, the clock's duty (1 or 2 ticks high) and the
//! DMA's FIFO decide whether a read meets the pins while they change.
//!
//! `DBG:ADC:SCAN?` tries every setting on the unit: with a smooth signal at
//! the input (the generator's 50 kHz sine) a sample far from the middle of
//! its neighbours is a wrong one. The best clean setting is then in force
//! (`DBG:ADC:RATE`).

use super::*;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The setting above 50 MS/s: bit 0 duty - 1, bits 1..2 the tick of the read
/// (TIM1 CC4), bit 3 the DMA's FIFO, bit 4 in force.
static SET: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timing {
    /// Ticks the ADC's clock is high.
    pub duty: u32,
    /// The tick (0 .. arr) of the read.
    pub tick: u32,
    pub fifo: bool,
}

impl Timing {
    fn bits(self) -> u32 {
        (self.duty.clamp(1, 2) - 1) | (self.tick & 3) << 1 | (self.fifo as u32) << 3
    }
    fn of(b: u32) -> Timing {
        Timing { duty: (b & 1) + 1, tick: b >> 1 & 3, fifo: b & 8 != 0 }
    }
}

/// 66.7 MS/s is on (up to 20 us/div).
#[inline(always)]
pub fn on() -> bool {
    SET.load(Relaxed) & 16 != 0
}

pub fn timing() -> Timing {
    Timing::of(SET.load(Relaxed))
}

pub fn set(on: bool, t: Option<Timing>) {
    let b = t.map_or(SET.load(Relaxed) & 15, Timing::bits);
    SET.store(b | (on as u32) << 4, Relaxed);
}

/// ADC clock (TIM8) and its read (TIM1 CC4) with `ticks` a sample, both off;
/// TIM1's enable starts TIM8 in hardware, always the same few ticks later.
#[inline(always)]
pub(super) unsafe fn clocks(ticks: u32, t: Timing) {
    w32(TIM8 + 0x2C, ticks - 1);
    w32(TIM8 + 0x34, t.duty);
    // Trigger mode from ITR0 = TIM1's TRGO = its counter enable.
    w32(TIM8 + 0x08, 6);
    w32(TIM1 + 0x04, 1 << 4);
    w32(TIM1 + 0x40, t.tick);
}

/// Stream 4: FIFO on, the memory side in words (half the SRAM accesses, and
/// up to 8 samples of patience).
pub(super) const CR_FIFO: u32 = (6 << 25) | (3 << 16) | (2 << 13) | (1 << 11) | (1 << 10);
pub(super) const CR_DIRECT: u32 = (6 << 25) | (3 << 16) | (1 << 13) | (1 << 11) | (1 << 10);
pub(super) const FCR_FIFO: u32 = 1 << 2 | 1;
pub(super) const FCR_DIRECT: u32 = 0x21;

/// Samples of a record looked at, records per setting and load.
const N: usize = 32_000;
const RECS: u32 = 16;
const SKIP: usize = 64;

/// One setting's result, without / with other work on the SRAM.
#[derive(Clone, Copy, Default)]
struct Res {
    wrong: [u32; 2],
    max: [u32; 2],
    /// Mean square of the second difference x 4.
    ms: [u32; 2],
}

/// (wrong samples, the largest distance, the sum of squares), in half codes:
/// twice a sample less its neighbours.
#[cfg_attr(target_os = "none", link_section = ".text.ovl.adcscan")]
fn look(d: &[u16]) -> (u32, u32, u64) {
    let (mut wrong, mut max, mut sq) = (0u32, 0u32, 0u64);
    let c = |i: usize| (d[i] & 0x3FF) as i32;
    let (mut a, mut b) = (c(0), c(1));
    for i in 2..d.len() {
        let x = c(i);
        let e = (2 * b - a - x).unsigned_abs();
        max = max.max(e);
        sq += (e * e) as u64;
        // 12 codes off the middle: far over the noise.
        wrong += (e > 24) as u32;
        (a, b) = (b, x);
    }
    (wrong, max, sq)
}

impl Scope {
    /// One linear record of N + SKIP raw samples at the memory's start;
    /// `load`: the CPU copies other SRAM meanwhile. False: it did not end.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.adcscan")]
    fn adc_take(&mut self, ticks: u32, t: Timing, load: bool) -> bool {
        unsafe {
            w32(TIM8, 0);
            w32(TIM1, 0);
            w32(S4, 0);
            crate::mmio::wait_eq(S4, 1, 0);
            w32(HIFCR, 0x3D);
            w32(TIM8 + 0x28, 0);
            w32(TIM8 + 0x18, 6 << 4);
            w32(TIM8 + 0x20, 1);
            w32(TIM8 + 0x44, 1 << 15);
            w32(TIM8 + 0x0C, 0);
            w32(TIM8 + 0x24, 0);
            w32(TIM1 + 0x28, 0);
            w32(TIM1 + 0x2C, ticks - 1);
            w32(TIM1 + 0x1C, 6 << 12);
            w32(TIM1 + 0x20, 1 << 12);
            w32(TIM1 + 0x44, 1 << 15);
            w32(TIM1 + 0x0C, 1 << 12);
            clocks(ticks, t);
            w32(TIM1 + 0x14, 1);
            w32(S4 + 0x08, GPIOB_IDR);
            w32(S4 + 0x0C, base() as u32);
            w32(S4 + 0x04, (N + SKIP) as u32);
            w32(S4 + 0x14, if t.fifo { FCR_FIFO } else { FCR_DIRECT });
            w32(S4, (if t.fifo { CR_FIFO } else { CR_DIRECT }) | 1);
            w32(TIM1, 1);
            let t0 = r32(DWT_CYCCNT);
            let p = recmem::at(N + 4 * SKIP) as *mut u32;
            let mut k = 0;
            while r32(S4 + 0x04) != 0 {
                if load {
                    for _ in 0..16 {
                        core::ptr::write_volatile(p.add(k), core::ptr::read_volatile(p.add(k ^ 1024)));
                        k = (k + 1) & 2047;
                    }
                }
                if r32(DWT_CYCCNT).wrapping_sub(t0) > 2_000_000 {
                    return false;
                }
            }
            w32(TIM1, 0);
            w32(TIM8, 0);
            crate::mmio::wait_eq(S4, 1, 0);
        }
        true
    }

    /// DBG:ADC:SCAN? <MS/s>: every setting at 50, 66 or 100 MS/s (the
    /// generator's sine at the input). Per setting `;<duty><tick><fifo>:
    /// <wrong>,<max>,<noise>/<the same with the SRAM busy>`: wrong samples
    /// of 512 000, the largest distance and the RMS from the middle of the
    /// two neighbours (codes; the RMS x 100). The first field: the setting
    /// put in force (66 MS/s only, a clean one), "-" none. ~0.1 s a setting;
    /// the stored record is gone.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.ovl.adcscan")]
    pub fn adc_scan(&mut self, msps: u32, out: &mut dyn FnMut(&[u8], Option<u32>)) {
        let ticks = match msps {
            50 => 4,
            100 => 2,
            _ => 3,
        };
        self.halt();
        self.stored_valid = false;
        self.deadline = 0;
        let mut best: Option<(u32, Timing)> = None;
        let mut rows = [Res::default(); 16];
        let duties: &[u32] = if ticks == 3 { &[1, 2] } else if ticks == 4 { &[2] } else { &[1] };
        let mut n = 0;
        for &duty in duties {
            for tick in 0..ticks {
                for fifo in [false, true] {
                    let t = Timing { duty, tick, fifo };
                    let r = &mut rows[n];
                    n += 1;
                    for load in [false, true] {
                        let l = load as usize;
                        let mut sq = 0u64;
                        for _ in 0..RECS {
                            #[cfg(target_os = "none")]
                            crate::wdt::kick_if_feeding();
                            if !self.adc_take(ticks, t, load) {
                                r.wrong[l] = u32::MAX;
                                break;
                            }
                            // SAFETY: the DMA has ended; the record's own memory.
                            let d = unsafe { core::slice::from_raw_parts(recmem::at(SKIP), N) };
                            let (w, m, s) = look(d);
                            r.wrong[l] += w;
                            r.max[l] = r.max[l].max(m);
                            sq += s;
                        }
                        r.ms[l] = (sq / (RECS as u64 * N as u64 / 64)) as u32;
                    }
                    if r.wrong == [0, 0] && best.map_or(true, |b| r.ms[0].max(r.ms[1]) < b.0) {
                        best = Some((r.ms[0].max(r.ms[1]), t));
                    }
                }
            }
        }
        unsafe {
            w32(S4, 0);
            w32(S4 + 0x14, FCR_DIRECT);
            w32(TIM8 + 0x08, 0);
            w32(TIM1 + 0x04, 0);
        }
        self.busy = false;
        let name = |t: Timing| t.duty * 100 + t.tick * 10 + t.fifo as u32;
        match best {
            Some((_, t)) => {
                out(b"", Some(name(t)));
                if ticks == 3 {
                    set(true, Some(t));
                }
            }
            None => out(b"-", None),
        }
        let mut n = 0;
        for &duty in duties {
            for tick in 0..ticks {
                for fifo in [false, true] {
                    let r = &rows[n];
                    n += 1;
                    out(b";", Some(name(Timing { duty, tick, fifo })));
                    for l in 0..2 {
                        out(if l == 0 { b":" } else { b"/" }, Some(r.wrong[l]));
                        out(b",", Some(r.max[l] / 2));
                        // ms = mean of e^2 x 64, e in half codes.
                        out(b",", Some((crate::scope_meas::sqrt(r.ms[l] as f32) * (100.0 / 16.0)) as u32));
                    }
                }
            }
        }
    }
}
