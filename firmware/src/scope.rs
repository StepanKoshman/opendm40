//! Oscilloscope: acquisition (scope_gen_v2_6.h) with the stock timebase,
//! vertical and offset maps (scope_gen_ui_v2_6.h).
//!
//! ADC 3PA1030 (10 bit) on PB0..PB9, clocked by TIM8 CH1 on PC6 at 50 MHz.
//! fs >= 50 MS/s: DMA1 stream 4 ch 6 (TIM1_CH4) GPIOB->IDR -> record;
//! fs <  50 MS/s: stream 3 ch 7 (TIM8_CH2) latches IDR at 50 MHz, stream 4 copies
//! the latch into the record at fs (as the stock firmware).
//! Software trigger: fs > STREAM_FS: one linear record per frame (CAP
//! samples), the crossing searched over every position that leaves a full
//! screen around it; fs <= STREAM_FS: a circular record searched continuously
//! across polls (stream_poll), stopped once the post-trigger part is in.
//! The analog front end is powered by PC4 (the stock raises it on the scope /
//! generator pages and lowers PE2, the DMM side; see rails()). While PC4 is
//! off poll() returns nothing (the scope is paused, the last frame stays).

use crate::num::F32Ops;
use crate::hwtrig::{self, HwTrig, Status};
use crate::mmio::{modify32, r32, w32};
use crate::pack10::{self, Codes};
use crate::packring;

#[path = "scope_level.rs"]
mod scope_level;
#[path = "scope_hw.rs"]
mod scope_hw;
#[path = "scope_fast.rs"]
pub mod scope_fast;
#[path = "adcscan.rs"]
pub mod adcscan;
#[path = "scope_stream.rs"]
mod scope_stream;
#[path = "scope_wave.rs"]
mod scope_wave;

const RCU_AHB1EN: u32 = 0x4002_3830;
const RCU_APB1EN: u32 = 0x4002_3840;
const RCU_APB2EN: u32 = 0x4002_3844;
const GPIOB: u32 = 0x4002_0400;
const GPIOC: u32 = 0x4002_0800;
const GPIOD: u32 = 0x4002_0C00;
const GPIOE: u32 = 0x4002_1000;
const GPIOB_IDR: u32 = GPIOB + 0x10;
const TIM1: u32 = 0x4001_0000;
const TIM8: u32 = 0x4001_0400;
const TIM3: u32 = 0x4000_0400;
const DMA1: u32 = 0x4002_6400;
const S3: u32 = DMA1 + 0x10 + 0x18 * 3;
const S4: u32 = DMA1 + 0x10 + 0x18 * 4;
const LIFCR: u32 = DMA1 + 0x08;
const HIFCR: u32 = DMA1 + 0x0C;

/// Settings record (0x080C0000, read only): the scope calibration pairs at
/// record offsets +0x08 (gain) / +0xA8 (offset), `cal_pair`.
///
/// Read through the record's RAM copy (dmm.rs `rec_u32`, `load_record`):
/// the record is in the slow flash bank, and the scope code reads it per
/// frame / measurement, also while an AD2 stream runs (a host's SCOP:MEAS? /
/// WAV:PRE? / DBG:HWTRIG? during a fast-log session: emu/fastlogtest.py
/// --poll, 2026-10-23).
pub fn rec_f32(off: u32) -> f32 {
    f32::from_bits(crate::dmm::rec_u32(off))
}

/// Screen = 400 columns, 10 divisions (graph height 280 rows, 8 x 35).
pub const COLS: usize = 400;
/// Trigger search window (samples), as the stock software refinement
/// around the comparator estimate (hwtrig path only).
const WIN: usize = 800;
/// Highest sample rate searched continuously in software (stream_poll): the
/// ring (CAP samples = 35 ms at 1.25 MS/s) must outlast the main-loop gap
/// between two polls with the pre-trigger part still in it.
const STREAM_FS: u32 = 1_250_000;
/// Longest busy-wait inside a poll for the post-trigger samples (us).
const STREAM_SPIN_US: u64 = 1000;
/// The record's memory (recmem.rs), in raw samples: CAP of its own, and
/// for a long capture (STOP, Single, DIGitize) and the phosphor's cells the
/// buffers above it that nothing uses at the time (`room`, up to
/// recmem::ALL). As the raw ring of the fast acquisitions (fs > PK_FS),
/// packed in place (pack10.rs) when it stops; the long ones from 25 MS/s
/// down are packed while they come (scope_fast.rs). Slow ones (fs <= PK_FS)
/// and the wave view keep a packed ring of PCAP samples in its first RB
/// bytes, filled each poll from a DMA staging ring of STG raw samples at its
/// top (`pk_drain`). Every stored record is packed.
pub use crate::recmem::CAP;
use crate::recmem::{self, Part, PRE};
/// The digital phosphor's counts (scope_dpo.rs, 27 230 B, 8-bit since
/// 0.4.25) take DPO_K samples just below the lowest part of the memory in
/// use (`room`), but only while the phosphor is shown (`dpo_eff`): with
/// nothing recording and CH2 off that is above CAP, and a STOP keeps
/// 83 000 samples. Its running frames have RUN_K samples as before. Roll,
/// the wave view, the decoder's log and Persist other than DPO / HOT have
/// the whole record (owner 2026-11-12). The claim changes in `start` only,
/// where the record before is given up anyway (and in `vacate`).
pub const DPO_K: usize = 14 * 1024 * cfg!(feature = "dpo") as usize;
const RUN_K: usize = CAP - DPO_K;
/// The cells' first slot (0: none) / wanted by the page (Persist DPO / HOT).
static DPO_AT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static DPO_WANT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Counts each claim (the phosphor zeroes its counts on a new one).
static DPO_GEN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The end of the rings in flight / of the stored record's (samples).
static TOP: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(CAP);
/// A running comparator record's raw ring (samples; 0: the whole BUF,
/// `capn`): only the screen and the trigger search window, so a frame is
/// captured and packed in microseconds instead of a full record (43 K
/// samples, ~0.9 ms at 50 MS/s, then packed) per frame (owner 2026-11-14:
/// "the scope is less responsive than the stock"). A STOP takes a full
/// capture of its own (stop_req), Single / DIGitize and the phosphor keep
/// the whole ring. Set by `start` only.
static SHORT_RING: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// The raw ring in flight: `SHORT_RING`, else the whole buffer.
fn ringn() -> usize {
    match SHORT_RING.load(core::sync::atomic::Ordering::Relaxed) {
        0 => capn(),
        r => r.min(capn()),
    }
}
/// Longest busy-wait for a short comparator record inside one poll (DWT
/// cycles, 250 us at 200 MHz): arm and the edge plus the post part in the
/// same pass when the signal repeats faster than that.
const HW_SPIN: u32 = 50_000;

/// The memory's samples for the rings in flight.
#[inline(always)]
fn capn() -> usize {
    TOP.load(core::sync::atomic::Ordering::Relaxed)
}

/// The cells' first slot (0: none).
#[inline(always)]
fn dpo_at() -> usize {
    DPO_AT.load(core::sync::atomic::Ordering::Relaxed)
}

/// The phosphor's memory (DPO_K * 2 bytes) and its claim count, while it is
/// claimed.
#[inline(never)] // size
pub fn dpo_tail() -> Option<(*mut u8, u32)> {
    let at = dpo_at();
    if DPO_K == 0 || at == 0 {
        return None;
    }
    Some((recmem::at(at) as *mut u8, DPO_GEN.load(core::sync::atomic::Ordering::Relaxed)))
}
/// The decoder's frame log (app_log.rs): its raw ring (16 K samples: 13 ms
/// at LOG_FS_MAX) at the start of BUF, the rest the log's memory.
pub const LOG_RING: usize = 16 * 1024;
/// The log stream's highest rate (10.9 samples a bit at 115200 baud).
#[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
pub const LOG_FS_MAX: u32 = 1_250_000;
/// The decoder's log stream runs (emu/decodetest.py's region C hooks gate
/// on it, as emu/regionc.py on hy3131::HANDED for the AD2 stream). Nothing
/// in the firmware reads it: `used` keeps it and its stores.
#[used]
pub static LOG_LIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Packed ring (samples): what RB holds packed, less 15 bytes, at most
/// the stock's 65 520-sample record (65 520 from CAP 42 K up).
pub const PCAP: usize = if (RB - 15) * 8 / 10 > 65_520 { 65_520 } else { (RB - 15) * 8 / 10 };
/// STG0 / RB / PCAP of the rings in flight (`capn`).
#[inline(never)] // size
fn stg0() -> usize {
    capn() - STG
}
fn rbn() -> usize {
    (stg0() * 2 - 4) / 5 * 5
}
fn pcap() -> usize {
    ((rbn() - 15) * 8 / 10).min(65_520)
}
/// Staging ring (raw samples, the top of BUF): 82 ms at PK_FS, the longest
/// main-loop gap it covers; a longer one restarts the acquisition.
const STG: usize = 2048;
const STG0: usize = CAP - STG;
/// Highest sample rate with the packed ring (from 100 ms/div).
const PK_FS: u32 = 25_000;
/// The coded ring's bytes (cring.rs; 4 more mirror its start): all of BUF
/// below the staging ring, a multiple of 5 (whole groups of 4 packed
/// codes). Packed (white noise) it holds RB * 8 / 10 samples, at least
/// PCAP.
const RB: usize = (STG0 * 2 - 4) / 5 * 5;
const _: () = assert!(PCAP * 10 / 8 <= RB && CAP % 4 == 0);
/// The part of BUF lent to the inrush capture (its ring length, as before
/// the record grew).
pub const INRUSH_LEN: usize = 26 * 1024;
// (`lin_len` clamps to capn(), shorter while the phosphor has its tail.)
const _: () = assert!(INRUSH_LEN <= CAP - DPO_K);
/// Linear record length at sample rate `fs`: the whole CAP, but no longer
/// in time than max(26 K samples, 0.1 s), so a slow timebase's pulse / runt
/// frame (one complete linear record each) does not wait longer than
/// before the record grew.
fn lin_len(fs: u32) -> usize {
    (fs as usize / 10).clamp(INRUSH_LEN, capn())
}
/// Stale samples held at the front of a comparator ring record
/// (dlog::scope_hold_head; device 2026-11-01 at 12.5 MS/s, also after the
/// ring wrapped: why there, unknown). The linear records discard theirs
/// instead (recmem::PRE); the stream path (fs <= STREAM_FS: sample 0 read
/// 400 ns or more after the start) showed none.
const HEAD_HW: usize = 2;
const _: () = assert!(crate::dlog::scope_stale_head(66_666_667) <= PRE);

#[inline(always)]
fn base() -> *mut u8 {
    recmem::at(0) as *mut u8
}

/// Ring state (SRAM, not the TCM `Scope`: the stack is at its budget).
struct Ring {
    /// The acquisition in flight / the wave view uses the packed ring.
    pk: bool,
    /// BUF holds raw DMA samples not yet packed (fast acquisitions).
    raw: bool,
    /// The long record packed while it comes (scope_fast.rs).
    fast: bool,
    /// Coded ring: staging read index, time of the last drain.
    rd: usize,
    t: u64,
    /// The stored record's first slot and its ring's size.
    off: usize,
    cap: usize,
    /// The raw ring had wrapped when `halt` stopped it (`pos` after the
    /// stop: the disable itself sets TCIF4).
    wrap: bool,
}

#[link_section = ".sram_bss"]
static mut RING: Ring = Ring { pk: false, raw: false, fast: false, rd: 0, t: 0, off: 0, cap: 0, wrap: false };

fn rg() -> &'static mut Ring {
    // SAFETY: main loop only, no reference kept across calls.
    unsafe { &mut *core::ptr::addr_of_mut!(RING) }
}

/// Code at ring slot `i` (raw ring) / sample `n` (coded ring) of the
/// record in flight.
#[inline(always)]
fn ring_at(i: usize, n: u64) -> u16 {
    if rg().raw {
        // SAFETY: i < the ring's size.
        unsafe { *recmem::at(i) & 0x3FF }
    } else if rg().fast {
        pack10::get(base(), i)
    } else {
        crate::cring::at(n as u32)
    }
}

#[link_section = ".dmabuf"]
static mut LATCH: [u32; 2] = [0; 2];

/// Hardware timer setups (flash 0x08049a54): fs, tim1 psc, tim1 arr, ccr4.
/// (Above 50 MS/s the last one is adcscan.rs's.)
const HW: [(u32, u32, u32, u32); 32] = [
    (66_666_667, 0, 2, 0),
    (50_000_000, 0, 3, 2),
    (25_000_000, 0, 7, 4),
    (12_500_000, 0, 15, 8),
    (10_000_000, 0, 19, 10),
    (6_250_000, 0, 31, 16),
    (5_000_000, 0, 39, 20),
    (2_500_000, 0, 79, 40),
    (1_250_000, 0, 159, 80),
    (1_000_000, 0, 199, 100),
    (625_000, 0, 319, 160),
    (500_000, 0, 399, 200),
    (250_000, 0, 799, 400),
    (125_000, 0, 1599, 800),
    (100_000, 0, 1999, 1000),
    (62_500, 0, 3199, 1600),
    (50_000, 0, 3999, 2000),
    (25_000, 0, 7999, 4000),
    (12_500, 0, 15999, 8000),
    (10_000, 0, 19999, 10000),
    (6_250, 0, 31999, 16000),
    (5_000, 1, 19999, 10000),
    (2_500, 3, 19999, 10000),
    (1_250, 7, 19999, 10000),
    (1_000, 9, 19999, 10000),
    (625, 15, 19999, 10000),
    (500, 19, 19999, 10000),
    (250, 39, 19999, 10000),
    (125, 79, 19999, 10000),
    (100, 99, 19999, 10000),
    (50, 199, 19999, 10000),
    (25, 399, 19999, 10000),
];

/// Timebases (s/div) and the stock Auto entries {fs, num, den, ppp}: each
/// column covers num/den points of the ppp-times upsampled stream.
pub const SDIV: [f32; 30] = [
    10e-9, 20e-9, 50e-9, 100e-9, 200e-9, 500e-9, 1e-6, 2e-6, 5e-6, 10e-6, 20e-6, 50e-6, 100e-6, 200e-6, 500e-6,
    1e-3, 2e-3, 5e-3, 10e-3, 20e-3, 50e-3, 100e-3, 200e-3, 500e-3, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0,
];
const TB: [(u32, u32, u32, u32); 30] = [
    (200_000_000, 1, 1, 20),
    (200_000_000, 1, 1, 10),
    (200_000_000, 1, 1, 4),
    (50_000_000, 1, 1, 8),
    (50_000_000, 1, 1, 4),
    (50_000_000, 5, 4, 2),
    (50_000_000, 5, 4, 1),
    (50_000_000, 5, 2, 1),
    (50_000_000, 25, 4, 1),
    (50_000_000, 25, 2, 1),
    (50_000_000, 25, 1, 1),
    (50_000_000, 125, 2, 1),
    // From 100 us/div: fs halved, 2500 samples/div (stock Normal table), so
    // a screen + trigger window fits the shortest linear record (26 K,
    // `lin_len`).
    (25_000_000, 125, 2, 1),
    (12_500_000, 125, 2, 1),
    (5_000_000, 125, 2, 1),
    (2_500_000, 125, 2, 1),
    (1_250_000, 125, 2, 1),
    (500_000, 125, 2, 1),
    (250_000, 125, 2, 1),
    (125_000, 125, 2, 1),
    (50_000, 125, 2, 1),
    (25_000, 125, 2, 1),
    (12_500, 125, 2, 1),
    (5_000, 125, 2, 1),
    (2_500, 125, 2, 1),
    (1_250, 125, 2, 1),
    (500, 125, 2, 1),
    (250, 125, 2, 1),
    (125, 125, 2, 1),
    (50, 125, 2, 1),
];
/// TB_MIN .. at 66.7 MS/s (adcscan.rs `on`), up to 20 us/div: at 50 us/div
/// a screen and its trigger window would not fit the phosphor's record.
const TB66: [(u32, u32, u32, u32); 8] = [
    (66_666_667, 1, 1, 6),
    (66_666_667, 1, 1, 3),
    (66_666_667, 5, 3, 2),
    (66_666_667, 5, 3, 1),
    (66_666_667, 10, 3, 1),
    (66_666_667, 25, 3, 1),
    (66_666_667, 50, 3, 1),
    (66_666_667, 100, 3, 1),
];

/// The entry of timebase `i` in force.
fn tbr(i: usize) -> (u32, u32, u32, u32) {
    match i.checked_sub(TB_MIN).and_then(|k| TB66.get(k)) {
        Some(t) if adcscan::on() => *t,
        _ => TB[i.min(TB.len() - 1)],
    }
}

/// User timebase range. Stock `SCOPE_TB_USER_MIN`/`MAX` = 3..29 (100 ns/div ..
/// 50 s/div, `scope_gen_ui_v2_6.h:522`/`523`; label list `scope_sdiv[30]`
/// `:494`). opendm40 now matches the full range: 3..29. In YT (non-roll) mode the
/// stock caps the index at 24 (1 s/div, `SCOPE_TB_YT_MAX`, `:524`); 22..29
/// (200 ms .. 50 s/div) run in roll mode when Roll is on.
pub const TB_MIN: usize = 3;
pub const TB_MAX: usize = 29;
/// Highest index usable in YT (non-roll) mode: 1 s/div (stock `SCOPE_TB_YT_MAX`).
pub const TB_YT_MAX: usize = 24;

/// Fewest samples of a stopped record a zoomed-in screen may hold
/// (`Scope::tb_floor`). `zoom_screen` rounds the window down to whole
/// samples and `sp_frame` stretches them over the 400 columns: a 2.5-sample
/// window drawn as 2 is 20 % off the s/div label and the X cursors, 12.5
/// as 12 is 4 %; from 16 the 1-2-5 timebases leave <= 0.8 % (62.5 as 62).
pub const ZOOM_MIN: u32 = 16;

/// One screen at timebase `tb` spans at least `n` samples of a record taken
/// at `fs` (exact, in integers; `Scope::zoom_screen` is the rounded window).
pub fn zoom_holds(tb: usize, fs: u32, n: u32) -> bool {
    let (fs_tb, num, den, ppp) = tbr(tb);
    let screen = (num * COLS as u32 / den / ppp).max(2) as u64;
    screen * fs as u64 >= n as u64 * fs_tb.max(1) as u64
}

/// The fastest timebase from `lo` whose screen holds `ZOOM_MIN` samples of
/// a record taken at `fs` (the window grows with the timebase index).
pub fn zoom_floor(lo: usize, fs: u32) -> usize {
    (lo..TB_MAX).find(|&t| zoom_holds(t, fs, ZOOM_MIN)).unwrap_or(TB_MAX)
}

/// V/div of hardware range r (x1 probe), front-end GPIO row {PC13, PB15, PD12,
/// PD13}, calibration voltage X_r and default gain point.
pub const VDIV: [f32; 10] = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0];
/// The user V/div steps (x1 probe), index = `Settings::vidx`: two digital
/// zoom steps (5 / 2 mV/div, `Settings::vzoom`) below the hardware ranges.
/// The front end has no gain above range 0's (4051 code x20, the top of
/// the stock ladder, `stock/re/analysis/scope_gen_v2_6.h`), so the zoom
/// steps show range 0's codes (~108 codes per 10 mV) stretched: 54 / 21.6
/// codes per division.
pub const VSTEPS: [f32; 12] = [0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0];
/// Highest `Settings::vidx`.
pub const VIDX_MAX: usize = 11;
const GPIO_ROW: [[u8; 4]; 10] = [
    [1, 1, 1, 0],
    [1, 1, 1, 1],
    [1, 0, 1, 1],
    [1, 0, 0, 1],
    [1, 0, 1, 0],
    [0, 1, 1, 0],
    [0, 1, 1, 1],
    [0, 1, 0, 1],
    [0, 0, 0, 1],
    [0, 0, 1, 0],
];
/// Probe factors (stock `scope_probe[13]`, probe index -3..9): x0.1 .. x1000.
/// Like the stock, the factor relabels only (readouts, V/div, trigger
/// level); the hardware range stays the same.
pub const PROBES: [f32; 13] = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0];
/// Probe button labels (scope settings window, Settings tab).
pub const PROBE_NAMES: [&str; 13] = ["x0.1", "x0.2", "x0.5", "x1", "x2", "x5", "x10", "x20", "x50", "x100", "x200", "x500", "x1000"];
const XR: [f32; 10] = [0.04, 0.04, 0.04, 0.4, 0.4, 0.4, 4.0, 4.0, 4.0, 4.0];
const G_DEFAULT: [f32; 10] = [944.0, 727.0, 598.0, 944.0, 727.0, 598.0, 944.0, 727.0, 598.0, 556.0];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrigMode {
    Auto,
    Normal,
    Single,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub run: bool,
    pub tb: usize,
    pub range: usize,
    pub ac: bool,
    /// Trigger level and zero position in screen rows (0..280, 140 = centre).
    pub trig_row: i32,
    pub pos: i32,
    pub rising: bool,
    pub mode: TrigMode,
    /// Probe factor (one of PROBES, x0.1 .. x1000): scales readouts and V/div
    /// labels only.
    pub probe: f32,
    /// Trigger position: screen column (0..=400) of the trigger point, 200 =
    /// centre (stock: always the centre). Sets the pre-trigger part of each
    /// record; ignored in roll mode.
    pub hpos: i32,
    /// Trigger type (trigsoft.rs: 0 edge, 1 pulse width, 2 runt). Pulse /
    /// runt are searched in software in a complete linear record (no
    /// comparator, no stream search); `rising` = a positive pulse.
    pub ttype: u8,
    /// Pulse width condition (trigsoft GT / LT / EQ) and width (s).
    pub pcond: u8,
    pub pwidth: f32,
    /// Runt: the second level (row, like trig_row).
    pub runt_row: i32,
    /// Trigger source (TSRC_*): CH1, or the generator's output computed
    /// from its timers (docs/scope-gen-channel.md; edge only, MCX only).
    pub tsrc: u8,
    /// Digital vertical zoom of range 0: 0 none (10 mV/div), 1 = 5 mV/div,
    /// 2 = 2 mV/div (`VSTEPS`). Always 0 on the other ranges (`apply`).
    pub vzoom: u8,
}

/// `Settings::tsrc` values.
pub const TSRC_CH1: u8 = 0;
pub const TSRC_GEN: u8 = 1;
/// The DMM channel (CH2, scope_ch2.rs): its stored samples searched for
/// the edge, the level on CH2's scale (`ch2_level`).
pub const TSRC_CH2: u8 = 2;
pub const TSRC_NAMES: [&str; 3] = ["CH1", "GEN", "DMM"];

/// Ticks of the 200 MHz timer clock the generator's output reaches the
/// MCX samples later than its timers say (DAC settling, the output and
/// input stages, the ADC pipeline): taken off the GEN phase of every
/// sample. Default: `DBG:GENTRIG:LAG 188` (37 ticks, 185 ns), measured on
/// the PWM path with the generator looped back to CH1 (PR #64 device
/// check); the DAC path's own lag is not measured yet
/// (docs/scope-gen-channel.md "Device check").
pub const GEN_LAG_DEFAULT: i32 = 37;
static GEN_LAG: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(GEN_LAG_DEFAULT);

pub fn gen_lag() -> i32 {
    GEN_LAG.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_gen_lag(ticks: i32) {
    GEN_LAG.store(ticks.clamp(-1_000_000, 1_000_000), core::sync::atomic::Ordering::Relaxed);
}

/// Longest busy-wait (DWT cycles, 1 ms) for the generator's phase before
/// a linear record whose window is shorter than a generator period
/// (`gen_ready`).
const GEN_SPIN: u32 = 200_000;
const DWT_CYCCNT: u32 = 0xE000_1004;

/// Round to the nearest integer (f64, no std; |x| < 2^52).
fn round_f64(x: f64) -> f64 {
    let t = (x + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    t as f64
}

impl Settings {
    /// Stock defaults: 200 us/div, 1 V/div, DC, rising, Auto, level row 105.
    pub const DEFAULT: Settings =
        Settings { run: true, tb: 13, range: 6, ac: false, trig_row: 105, pos: 0, rising: true, mode: TrigMode::Auto, probe: 1.0, hpos: 200, ttype: 0, pcond: 0, pwidth: 1e-3, runt_row: 70, tsrc: TSRC_CH1, vzoom: 0 };

    /// User V/div step index into `VSTEPS` (0 = 2 mV .. 11 = 10 V/div).
    #[inline(never)] // size
    pub fn vidx(&self) -> usize {
        if self.range == 0 { 2 - self.vzoom.min(2) as usize } else { self.range.min(9) + 2 }
    }

    /// Set the V/div step (`vidx`): the hardware range and the zoom.
    #[inline(never)] // size
    pub fn set_vidx(&mut self, i: usize) {
        let i = i.min(VIDX_MAX);
        self.range = i.saturating_sub(2);
        self.vzoom = 2u8.saturating_sub(i as u8);
    }

    /// V/div at the x1 probe (the zoom applied).
    #[inline(never)] // size
    pub fn vdiv1(&self) -> f32 {
        VSTEPS[self.vidx()]
    }
}

/// A finished frame: the visible window of the record, or (roll mode, empty
/// `data`) per-column min/max codes in `cols` (u16::MAX = no data yet).
pub struct Frame<'a> {
    pub data: Codes,
    pub cols: Option<&'a [(u16, u16); COLS]>,
    pub trig: Option<usize>,
    pub fs: u32,
    #[allow(dead_code)] // frame counter, not read by the firmware
    pub seq: u32,
}

/// The user's zero calibration (opendm40, owner 2026-11-14: a 1.5 mV offset
/// on a shorted probe): per hardware range, where 0 V really lands minus
/// where the factory calibration puts it, in half ADC codes. The offset
/// PWM aims that much lower (`apply`), so 0 V sits on the factory zero code
/// and every conversion stays the factory one. Settings > Save > Zero cal
/// (scope_page.rs sp_zero_*) measures it; the settings record keeps it.
static mut ZTRIM: [i8; 10] = [0; 10];

fn ztrim() -> &'static mut [i8; 10] {
    // SAFETY: main loop only.
    unsafe { &mut *core::ptr::addr_of_mut!(ZTRIM) }
}

/// The zero calibration (persist).
pub fn zero_trim() -> [i8; 10] {
    *ztrim()
}

pub fn set_zero_trim(t: [i8; 10]) {
    *ztrim() = t;
}

fn cal_pair(off: u32, i: usize, dflt: (f32, f32)) -> (f32, f32) {
    let a = off + 8 * i as u32;
    let (p0, p1) = (rec_f32(a), rec_f32(a + 4));
    let ok = |v: f32| v.is_finite() && v > 0.0 && v < 1024.0;
    if ok(p0) && ok(p1) && (p0 - p1).abs() > 10.0 { (p0, p1) } else { dflt }
}

fn pin(port: u32, n: u32, high: bool) {
    unsafe { w32(port + 0x18, if high { 1 << n } else { 1 << (n + 16) }) };
}

/// A rail pin's real level: an output (MODER 01) driven high (OCTL).
#[inline(never)] // size
fn rail_on(port: u32, n: u32) -> bool {
    unsafe { r32(port) >> (2 * n) & 3 == 1 && r32(port + 0x14) >> n & 1 != 0 }
}

fn out(port: u32, n: u32) {
    unsafe {
        modify32(port + 0x0C, 3 << (2 * n), 0);
        modify32(port + 0x08, 0, 3 << (2 * n));
        modify32(port, 3 << (2 * n), 1 << (2 * n));
    }
}

#[link_section = ".dmabuf"]
static mut ROLL_COLS: [(u16, u16); COLS] = [(0, 0); COLS];

/// Roll mode (stock: from 200 ms/div): continuous circular capture.
pub const TB_ROLL: usize = 22;

pub struct Scope {
    pub s: Settings,
    /// Roll display enabled (used from TB_ROLL up).
    pub roll: bool,
    /// DMM rail (PE2) on; `powered` is the scope rail (PC4).
    dmm_on: bool,
    rolling: bool,
    roll_written: u64,
    roll_last_wr: usize,
    roll_next: u64,
    busy: bool,
    deadline: u64,
    seq: u32,
    relay_until: u64,
    last_pc13: u8,
    powered: bool,
    screen: usize,
    rec: usize,
    // Stop-and-zoom: the last captured record, kept in BUF while stopped so a
    // timebase change re-renders it at the new s/div (stock §3 "Zoom", state 6).
    stored_valid: bool,
    /// Counts the stored records (`snapshot_mark`): the protocol decoder
    /// (app_decode.rs) decodes a record once.
    pub rec_gen: u32,
    /// The protocol decoder still reads the record: the next acquisition
    /// waits (a running scope's record is overwritten by the next one).
    pub hold_restart: bool,
    /// Protocol decoder frame log (app_log.rs, `log_begin`): BUF lent, the
    /// DMA fills a circular raw ring of LOG_RING samples at its start at
    /// `log_fs`, never stopped (no trigger, no frames); `log_live` while it
    /// runs, `log_gen` counts its starts, `log_wr` the samples written
    /// (`log_poll`), `log_ms` / `log_cyc` the last poll.
    log: bool,
    log_live: bool,
    log_fs: u32,
    log_gen: u32,
    log_wr: u64,
    log_last: usize,
    log_ms: u64,
    log_cyc: u32,
    #[cfg_attr(not(feature = "dec-log"), allow(dead_code))]
    log_settle: bool,
    stored_len: usize,
    stored_trig: Option<usize>,
    stored_anchor: usize,
    stored_fs: u32,
    /// Timebase the stored record was captured at (a stopped zoom changes
    /// `s.tb` only): the scope CSV header's.
    stored_tb: u8,
    /// Hardware range the stored codes were captured with (the code -> volts
    /// gain); the current range only sets the display scale while stopped.
    stored_range: usize,
    /// V/div (x1 probe) the stored record was shown at: its position rows
    /// are at this scale (v_centre).
    stored_vdiv: f32,
    /// Stored record came from roll mode: newest sample at the right edge.
    stored_roll: bool,
    /// The stored record is the frame on screen; false: a complete linear
    /// record poll() did not show (no trigger in it), kept for a STOP
    /// before the next acquisition starts (`finish`, `freeze`).
    stored_drawn: bool,
    /// Emit one re-render of the stored record on the next poll (set on any
    /// settings change while stopped and by `refresh`); no periodic re-render.
    zoom_pending: bool,
    /// A STOP mid-acquisition left the screen showing a frame that is not
    /// a window of the stored record (`freeze` returned false): until the
    /// next re-render (zoom / pan, `zoom_frame`), `refresh_shown` does not
    /// replace it with the untriggered snapshot.
    off_record: bool,
    /// Settings, trigger levels (volts) and the wave view's V/div the stored
    /// record was captured with: the scope CSV header's (a stopped change
    /// only re-renders the record).
    stored_s: Settings,
    stored_tv: f32,
    stored_rv: f32,
    stored_wvd: f32,
    /// Comparator trigger engine (hwtrig.rs): DAC2 level, TIM2 post count
    /// gating TIM1. `hw_mode`: the acquisition in flight uses it (circular
    /// record over CAP); `hw_t0`: its start time (health check).
    pub hw: HwTrig,
    /// Frequency counter on the comparator (fcnt.rs): TIM2 is its while
    /// it runs, the trigger is the software one.
    pub fcnt: crate::fcnt::Counter,
    hw_mode: bool,
    hw_t0: u64,
    /// Trigger level and the runt's second level in volts (wave: SI) at
    /// the probe tip: what a scale change keeps (owner 2026-10-25: a V/div
    /// / probe / position change kept the row, so the level in volts
    /// changed). The rows in `s` follow them (`sync_levels`), clamped to
    /// the screen; the hardware / software trigger uses the volts. NaN:
    /// not known yet, taken from the rows at the next `apply`.
    trig_v: f32,
    runt_v: f32,
    /// Position (rows) the stored record was captured with: the offset PWM
    /// had moved its codes by that much (volts(), see v_centre).
    stored_pos: i32,
    /// Continuous software trigger in flight (fs <= STREAM_FS): circular
    /// record over CAP; absolute sample count in roll_written / roll_last_wr.
    stream: bool,
    /// Next absolute sample to examine, its ring index, the hysteresis state
    /// (find_trigger's `armed`) carried across polls, the crossing found.
    st_scan: u64,
    st_idx: usize,
    st_armed: bool,
    st_found: Option<u64>,
    st_poll: u64,
    /// Run-state chip (stock status strings): 0 WAIT, 1 AUTO (untriggered
    /// frame), 2 T'D (triggered frame), 3 RUN (roll).
    pub status: u8,
    last_frame: u64,
    /// The stored record is being read (scope CSV, scope_csv.rs): `apply`
    /// keeps the scope stopped, so BUF is not overwritten.
    pub hold: bool,
    /// A host reads the stored record (WAV:DATA?, scope_wav.rs, streamed
    /// over USBTMC): kept stopped like `hold`; set by the main loop.
    pub host_read: bool,
    /// DIGitize (SCPI): stop after the next frame (triggered or, in Auto,
    /// the untriggered one), whatever the sweep; no roll meanwhile. Cleared
    /// by any run / stop change (`apply`).
    pub one_shot: bool,
    /// A STOP waits for the capture `one_shot` restarted (`apply`): a
    /// record of at most the screen + 1 s (`rec_split`), ended at that
    /// time with what is in (`deadline`), untriggered in any sweep
    /// (`untrig_ok`).
    stop_req: bool,
    /// Source DMM (the wave view, `wave_enter`): the record is the HY3131
    /// AD2 stream drained from the logger ring (`WaveSource`), not the MCX
    /// DMA; `wv` its state, `mcx` the MCX settings to restore on exit.
    wave: bool,
    /// BUF is lent to the inrush capture (src/inrush.rs, `lend_buf`): no
    /// acquisition, no stored record, until `return_buf`.
    lent: bool,
    /// Code -> SI of the stored record (wave: `stored_ab`, the scale it
    /// was captured with).
    stored_ab: (f32, f32),
    /// The generator against the acquisition in flight (its sample 0;
    /// None: the generator was off, the reading failed, a comparator
    /// record or the wave view) and the generator epoch it was read in;
    /// `rec_base`: the absolute sample index of BUF[0] for the next
    /// `snapshot_mark` (a linearised ring); `stored_gen`: against the
    /// stored record's BUF[0].
    gsync: Option<(crate::gen::Sync, u32)>,
    rec_base: u64,
    /// Leading samples the linear record in flight discards (written to
    /// DMA.pre, dlog::scope_stale_head); 0 for the ring paths.
    lin_pre: usize,
    stored_gen: Option<crate::gen::Sync>,
    /// The GEN trace is shown: every MCX record needs the generator's
    /// phase, so the comparator (whose stop time is not known) is off.
    pub gen_trace: bool,
    /// The GEN trace's V/div: a scope_ui::VDIV_VAL index; 255 = not set
    /// yet (CH1's; set to CH1's when the trace is turned on).
    pub gen_vdiv: u8,
    /// The DMM CH2 is shown (docs/scope-gen-channel.md section 2): every
    /// record needs its time (`rec_time`), the comparator is off.
    pub ch2_on: bool,
    /// CH2's position (app_ch2 `Ch2::pos`): its trigger level's zero row.
    pub ch2_pos: i16,
    /// The acquisition in flight: DWT count of its sample 0 (None: a
    /// comparator record, the wave view) and DWT cycles per sample; the
    /// stored record's (BUF[0]).
    t_s0: Option<u32>,
    t_step: f32,
    stored_t0: Option<u32>,
}

/// The DMM-input source of the scope page (docs/dmm-input-scope-
/// feasibility.md 5.2 point 3): what the record needs from the AD2 stream.
/// Implemented over src/logger.rs `wave` (the ring the stream ISR fills
/// and the ISR's trigger, trigsoft::Stream on every sample) in app.rs; a
/// host test can feed synthetic samples.
pub trait WaveSource {
    /// Pop every buffered AD2 sample (19-bit signed, oldest first).
    fn drain(&mut self, f: &mut dyn FnMut(i32)) -> u32;
    /// Holes in the stream so far (ring full, conversions the ISR missed):
    /// a change restarts the record after the hole.
    fn dropped(&self) -> u32;
    /// Trigger configuration for the ISR (`min`: the first sample index
    /// `first` reports); its generation.
    fn set_trigger(&mut self, c: &crate::trigsoft::StreamCfg, min: u32) -> u32;
    fn trigger_off(&mut self);
    /// Events (sample indices) since `*seen`, oldest first.
    fn events(&mut self, seen: &mut u32, f: &mut dyn FnMut(u32));
    fn event_count(&self) -> u32;
    /// The first event at or after the minimum of generation `gen`.
    fn first(&self, gen: u32) -> Option<u32>;
}

/// The DMM wave view's timebases: 1 ms/div (index 15) .. 50 s/div, roll
/// from 200 ms/div as the MCX scope (docs/dmm-input-scope-feasibility.md
/// 3.1: the AD2 band is ~0.25 x the rate, nothing faster to show; 1 ms/div
/// needs the chip's top rate, 76.8 kS/s, 11.12).
pub const WAVE_TB_MIN: usize = 15;

/// AD2 rate (a hy3131::ad2_r26_for rung) for a wave timebase: >= 400
/// samples per screen up to 20 ms/div: 76800 S/s at 1 ms/div and 38400 at
/// 2 ms/div (768 samples on the 10 divisions; the hybrid / plain DMA
/// frames, feasibility 11.12 / 11.11), 9600 S/s at 5 ms/div. The chip's
/// sinc^3 decimator band-limits each rung (~0.25 x the rate): the RMS of a
/// square's samples reads 0.5 / 1 / 1.9 / 3.8 % low at 9600 / 4800 / 2400 /
/// 1200 S/s (device d8e249d: Vrms -1.6 % from 50 ms/div;
/// docs/dmm-input-scope-feasibility.md 3.2).
#[inline(never)] // size
pub const fn wave_fs_for(tb: usize) -> u32 {
    match tb {
        0..=15 => 76800,
        16 => 38400,
        17 => 9600,
        18 | 19 => 4800,
        20 | 21 => 2400,
        _ => 1200,
    }
}

/// The sample rate (S/s) timebase `tb` gives: MCX, or the Wave view's
/// stream (`wave`); `Scope::sample_rate` (ACQ:SRAT?) at that timebase.
pub fn tb_rate(tb: usize, wave: bool) -> u32 {
    if wave { wave_real_fs(wave_fs_for(tb)) } else { tbr(tb).0 }
}

/// The sample rate a wave frame's measurements, FFT and CSV use for the
/// stream rung `fs` (`wave_fs_for`): the chip's real rate (hy3131.rs
/// AD2_OSR32_REAL_MHZ, the datasheet's since device c830e09: its 76 575 made
/// the Wave view's 1 ms/div read a 40 Hz square as 39.88 Hz).
pub const fn wave_real_fs(fs: u32) -> u32 {
    if fs == 76_800 { (crate::hy3131::ad2_real_rate_mhz(0) + 500) / 1000 } else { fs }
}

/// One vertical step of the wave view: V/div (SI), the MF range item
/// (`ui::range_items`, `Dmm::set_range`) it shows, and whether it is that
/// range's full-scale step (+-full on the 8 divisions: V/div = full / 4).
/// Ascending; the V/div + / - buttons, the pinch and AUTO step this list.
pub type WaveStep = (f32, u8, bool);

/// V function: 60 mV (item 5), 600 mV (0), 6 / 60 / 600 / 1000 V (1..4).
/// Between two full-scale steps the 1-2-5 values; each runs on the lowest
/// range whose AD2 window holds its +-4 divisions with >= 20 % to spare
/// (feasibility 3.3: +-125 mV, +-1.25 V, +-12.5 V, +-125 V, +-1250 V), so
/// the range changes only where a step needs it (2 V/div stays on 6 V).
pub const WAVE_STEPS_V: [WaveStep; 19] = [
    (0.015, 5, true),
    (0.02, 5, false),
    (0.05, 0, false),
    (0.1, 0, false),
    (0.15, 0, true),
    (0.2, 0, false),
    (0.5, 1, false),
    (1.0, 1, false),
    (1.5, 1, true),
    (2.0, 1, false),
    (5.0, 2, false),
    (10.0, 2, false),
    (15.0, 2, true),
    (20.0, 2, false),
    (50.0, 3, false),
    (100.0, 3, false),
    (150.0, 3, true),
    (200.0, 3, false),
    (250.0, 4, true),
];

/// A function: 600 / 6000 uA, 60 / 600 mA, 6 / 10 A (items 0..5); windows
/// +-2.6 / +-26 mA, +-250 mA, +-2.5 A, +-12.5 A (10 A: its own full-scale
/// step only). 500 mA/div -> 1 A/div moves from the mA to the A jack, as
/// the range step always did.
pub const WAVE_STEPS_A: [WaveStep; 19] = [
    (150e-6, 0, true),
    (200e-6, 0, false),
    (500e-6, 0, false),
    (1e-3, 1, false),
    (1.5e-3, 1, true),
    (2e-3, 1, false),
    (5e-3, 1, false),
    (10e-3, 2, false),
    (15e-3, 2, true),
    (20e-3, 2, false),
    (50e-3, 2, false),
    (0.1, 3, false),
    (0.15, 3, true),
    (0.2, 3, false),
    (0.5, 3, false),
    (1.0, 4, false),
    (1.5, 4, true),
    (2.0, 4, false),
    (2.5, 5, true),
];

/// The wave view's step list of the V (`amps` false) or A function.
#[inline(never)] // size
pub fn wave_steps(amps: bool) -> &'static [WaveStep] {
    if amps { &WAVE_STEPS_A } else { &WAVE_STEPS_V }
}

/// Index of the full-scale step of range item `item` (None: no such
/// range in the list).
pub fn wave_full_step(amps: bool, item: u8) -> Option<usize> {
    wave_steps(amps).iter().position(|s| s.1 == item && s.2)
}

/// Index of the step showing `vdiv` (exact: the values come from the list).
pub fn wave_step_of(amps: bool, vdiv: f32) -> Option<usize> {
    wave_steps(amps).iter().position(|s| s.0 == vdiv)
}

/// The pinch in the wave view: the step for span ratio `r` (now / start;
/// fingers apart = zoom in) from step `i0`, taken once its V/div is
/// reached (as PINCH_STEP: a step only once its ratio is reached).
pub fn wave_pinch_step(amps: bool, i0: usize, r: f32) -> usize {
    let st = wave_steps(amps);
    let i0 = i0.min(st.len() - 1);
    let want = st[i0].0 / r.fmax(1e-3);
    if r >= 1.0 {
        (0..=i0).find(|&i| st[i].0 >= want * 0.999).unwrap_or(i0)
    } else {
        (i0..st.len()).rev().find(|&i| st[i].0 <= want * 1.001).unwrap_or(i0)
    }
}

/// Minimum interval between two triggered wave frames (ms): the drawing,
/// not the trigger, is the limit (25 frames/s).
const WAVE_FRAME_MS: u64 = 40;

/// Scale of a wave record: SI = a + b * code (10-bit code, trigsoft::
/// ad2_code10), the V/div shown (a `wave_steps` value: only the screen,
/// the codes do not depend on it), unit and coupling (dmm::Ad2Scale).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WaveScale {
    pub a: f32,
    pub b: f32,
    pub vdiv: f32,
    pub amps: bool,
    pub ac: bool,
}

impl WaveScale {
    /// From the raw-code scale (SI = raw * per_code - offset): a code
    /// stands for the centre of its 512 raw codes.
    #[inline(never)] // size
    pub fn of(per_code: f32, offset: f32, vdiv: f32, amps: bool, ac: bool) -> WaveScale {
        let b = 512.0 * per_code;
        WaveScale { a: (256.0 - 512.0 * 512.0) * per_code - offset, b, vdiv, amps, ac }
    }
}

#[derive(Clone, Copy)]
struct Wave {
    sc: WaveScale,
    /// Rate of the stream the record is taken at; `restart`: the app must
    /// (re)start the stream at `fs` (`take_wave_restart`); `live`: it runs
    /// at `fs` and the record follows it (`wave_live`).
    fs: u32,
    restart: bool,
    live: bool,
    /// Samples drained this stream (= the ring / ISR sample index, u64),
    /// the index stored at packed slot 0 (slot of n = (n - slot0) % PCAP), the
    /// first index of the current record (after a resync), the ring's drop
    /// count seen.
    tot: u64,
    slot0: u64,
    first: u64,
    dropped: u32,
    /// Discard the backlog at the next arm (after STOP, a drop).
    stale: bool,
    /// Trigger: ISR generation, events seen, the earliest index the next
    /// frame may trigger at, an incomplete candidate (post part not in),
    /// a complete one waiting for the frame interval.
    gen: u32,
    seen: u32,
    next_min: u64,
    pend: Option<u64>,
    ready: Option<u64>,
    last_emit: u64,
    /// The last frame shown: its centre index and trigger (STOP keeps it).
    shown: Option<(u64, Option<u64>)>,
    /// Roll: samples per column, the current column's min / max and count.
    per: u32,
    racc: (u16, u16),
    rn: u32,
    /// Settings of the wave view (kept across entries, `wave_exit`) and
    /// the MCX settings to restore.
    s: Settings,
    mcx: Settings,
}

/// The wave state: a static, not a field of `Scope` in the App on the main
/// stack. On the device in SRAM (.dmabuf, NOLOAD: no 224-byte .data load
/// image in region B; region B audit #6), set up by `Scope::new` before any
/// other use. Main loop only.
#[cfg_attr(target_os = "none", link_section = ".dmabuf")]
static mut WAVE: Wave = Wave::NEW;

fn wv() -> &'static mut Wave {
    // SAFETY: main loop only (the ISR never sees it), no reference kept
    // across a call that takes another.
    unsafe { &mut *core::ptr::addr_of_mut!(WAVE) }
}

impl Wave {
    const NEW: Wave = Wave {
        sc: WaveScale { a: 0.0, b: 1.0, vdiv: 1.0, amps: false, ac: false },
        fs: 4800,
        restart: false,
        live: false,
        tot: 0,
        slot0: 0,
        first: 0,
        dropped: 0,
        stale: true,
        gen: 0,
        seen: 0,
        next_min: 0,
        pend: None,
        ready: None,
        last_emit: 0,
        shown: None,
        per: 1,
        racc: (u16::MAX, 0),
        rn: 0,
        s: Settings { tb: 18, trig_row: 140, ..Settings::DEFAULT },
        mcx: Settings::DEFAULT,
    };
}

impl Scope {
    #[inline(never)] // size
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub fn new() -> Self {
        unsafe {
            modify32(RCU_AHB1EN, 0, (1 << 22) | 0x1F);
            modify32(RCU_APB2EN, 0, 0b11);
            modify32(RCU_APB1EN, 0, 1 << 1);
            // PB0..PB9 inputs with pull-down.
            modify32(GPIOB, 0xF_FFFF, 0);
            modify32(GPIOB + 0x0C, 0xF_FFFF, 0xA_AAAA);
            // PC6: TIM8_CH1 (AF3). PC8: TIM3_CH3 (AF2) offset PWM.
            modify32(GPIOC + 0x20, 0xF << 24, 3 << 24);
            modify32(GPIOC + 0x08, 3 << 12, 3 << 12);
            modify32(GPIOC, 3 << 12, 2 << 12);
            modify32(GPIOC + 0x24, 0xF, 2);
            modify32(GPIOC, 3 << 16, 2 << 16);
            w32(TIM3 + 0x28, 0);
            w32(TIM3 + 0x2C, 20000);
            w32(TIM3 + 0x1C, (6 << 4) | (1 << 3));
            w32(TIM3 + 0x20, 1 << 8);
            w32(TIM3 + 0x14, 1);
            w32(TIM3, 1 | (1 << 7));
        }
        // Range / coupling GPIOs; PC4 / PE2 keep their current levels.
        for (p, n) in [(GPIOC, 13), (GPIOB, 15), (GPIOD, 12), (GPIOD, 13), (GPIOE, 3)] {
            out(p, n);
        }
        let mut sc = Scope {
            s: Settings::DEFAULT,
            busy: false,
            deadline: 0,
            seq: 0,
            relay_until: 0,
            last_pc13: 2,
            // The levels board::init left (PE2 = 1, PC4 = 0). This used to
            // claim "scope on" while PC4 was low: rails() then never raised
            // PC4 with Both always or a non-DMM start page, and a later
            // switch to the scope dropped PE2 with PC4 still low, both rails
            // off = the power hold gone (the meter switched off, 2026-10-26).
            powered: rail_on(GPIOC, 4),
            screen: 0,
            rec: 0,
            roll: true,
            dmm_on: rail_on(GPIOE, 2),
            rolling: false,
            roll_written: 0,
            roll_last_wr: 0,
            roll_next: 0,
            stored_valid: false,
            rec_gen: 0,
            hold_restart: false,
            log: false,
            log_live: false,
            log_fs: 0,
            log_gen: 0,
            log_wr: 0,
            log_last: 0,
            log_ms: 0,
            log_cyc: 0,
            log_settle: false,

            stored_len: 0,
            stored_trig: None,
            stored_anchor: 0,
            stored_fs: 0,
            stored_tb: 0,
            stored_range: 0,
            stored_vdiv: 0.01,
            stored_roll: false,
            stored_drawn: false,
            zoom_pending: false,
            off_record: false,
            stored_s: Settings::DEFAULT,
            stored_tv: 0.0,
            stored_rv: 0.0,
            stored_wvd: 1.0,
            hw: HwTrig::new(),
            fcnt: crate::fcnt::Counter::new(),
            hw_mode: false,
            hw_t0: 0,
            trig_v: f32::NAN,
            runt_v: f32::NAN,
            stored_pos: 0,
            stream: false,
            st_scan: 0,
            st_idx: 0,
            st_armed: false,
            st_found: None,
            st_poll: 0,
            status: 0,
            last_frame: 0,
            hold: false,
            host_read: false,
            one_shot: false,
            stop_req: false,
            wave: false,
            lent: false,
            stored_ab: (0.0, 1.0),
            gsync: None,
            rec_base: 0,
            lin_pre: 0,
            stored_gen: None,
            gen_trace: false,
            gen_vdiv: 255,
            ch2_on: false,
            ch2_pos: 0,
            t_s0: None,
            t_step: 1.0,
            stored_t0: None,
        };
        // WAVE is not loaded on the device (.dmabuf): set up in place.
        unsafe { core::ptr::addr_of_mut!(WAVE).write(Wave::NEW) };
        crate::cring::init(base(), RB as u32);
        sc.hw.init();
        // Comparator trigger on by default (the stock always uses it): the
        // software search of a linear record only covered CAP - screen = 1624
        // samples from 100 us/div up (65 us .. 0.65 ms at 100 us .. 1 ms/div),
        // so a slow signal triggered only now and then (device 2026-10-14:
        // 100 Hz square, 1/5 .. 4/5 frames T'D at 100 us .. 1 ms/div; with
        // the comparator 16/16, 1891 hits, 0 misses, refined crossing -1..+7
        // samples from the estimate). Three misses in a row still hand the
        // scope back to the software trigger until the next range / timebase
        // / coupling / edge / mode change (apply); DBG:HWTRIG:ENABLE 0|1 switches
        // it at run time. hwtrig::DEFAULT_ENABLED stays the module default.
        sc.hw.set_enabled(true);
        sc.apply(Settings::DEFAULT, 0);
        sc
    }

    /// Stock auto timeout (ms) of the current timebase (scope_auto_timeout_ms).
    fn auto_timeout(&self) -> u64 {
        match self.s.tb {
            0..=15 => 100,
            16 => 200,
            17 => 500,
            18 => 1000,
            _ => 2000,
        }
    }

    /// The acquisition about to start keeps a long record (the coded
    /// ring's coding on): Single, DIGitize (not a STOP's capture: the
    /// screen + 0.5 s), roll.
    fn long_rec(&self) -> bool {
        self.s.mode == TrigMode::Single || (self.one_shot && !self.stop_req) || self.roll_ok()
    }

    /// SCPI RUN: a pending STOP / DIGitize no longer ends the run (`apply`
    /// sees no run change while one is pending).
    pub fn run_on(&mut self) {
        self.one_shot = false;
        self.stop_req = false;
    }

    /// An untriggered frame may end the capture: Auto, or a STOP's capture
    /// (`stop_req`) in any sweep.
    fn untrig_ok(&self) -> bool {
        self.s.mode == TrigMode::Auto || self.stop_req
    }

    fn set_status(&mut self, st: u8) {
        self.status = st;
    }

    pub fn apply(&mut self, s: Settings, now: u64) {
        let mut s = s;
        if self.held() && !self.s.run {
            s.run = false;
        }
        if s.run != self.s.run {
            self.one_shot = false;
            // STOP: the capture in flight has overwritten the frame shown
            // before in BUF, and a running frame's record is only its
            // screen and trigger window. The run ends with one more
            // complete capture of the DIGitize length instead (pre- and
            // post-trigger parts at the trigger position, no seam): it goes
            // on with `one_shot` until that frame (poll_src). A second STOP
            // meanwhile freezes what is in (`freeze`). Roll and the wave
            // view freeze at once (their rings are linearised).
            if self.s.run && !s.run && !self.roll_ok() && !self.wave && !self.stop_req {
                s.run = true;
                self.one_shot = true;
                self.stop_req = true;
                // The run-state chip: WAIT until that capture is in.
                self.status = 0;
            } else {
                self.stop_req = false;
            }
        }
        // A new trigger mode or a RUN press waits for its first frame (WAIT).
        // So does leaving the roll range: the roll chip (RUN) and the roll
        // trace would otherwise stay until the first triggered frame (in
        // Normal possibly never).
        let rolls = |x: &Settings| self.roll && x.tb >= TB_ROLL && x.mode != TrigMode::Single;
        if s.mode != self.s.mode || (s.run && !self.s.run) || (self.status == 3 && !rolls(&s)) {
            self.set_status(0);
        }
        // A STOP that reaches here (roll, the wave view, a second STOP while
        // the capture of the first is pending) freezes what is on screen;
        // any other change just aborts the acquisition in flight (it
        // restarts in poll()). The first STOP's capture (`stop_req` above)
        // is what release/0.4.0's deferred STOP (PR #219) does there.
        let redraw = if self.s.run && !s.run {
            let r = self.freeze(now);
            self.off_record = !r;
            r
        } else {
            self.halt();
            if s.run {
                self.off_record = false;
            }
            true
        };
        // Roll on: full 3..29 (22.. rolls). Roll off: YT only, capped at 24
        // (1 s/div). Single never rolls (one linear record), so it is capped at
        // the YT maximum too: at 2..50 s/div a full linear record would take
        // 21..532 s with nothing drawn until it completes.
        let top = if self.roll && s.mode != TrigMode::Single { TB_MAX } else { TB_YT_MAX };
        s.tb = s.tb.clamp(if self.wave { WAVE_TB_MIN } else { TB_MIN }, top);
        // Stopped: no zoom in past the record's resolution (`tb_floor`; the
        // page's gestures toast "Max zoom", SCPI TIM:SCAL is clamped
        // silently); the floor never goes above the timebase shown.
        if !s.run && !self.s.run {
            s.tb = s.tb.max(self.tb_floor().min(self.s.tb));
        }
        // Stop-and-zoom: while stopped any change re-renders the stored record
        // at the new settings. The timebase is never clamped to the captured
        // extent: zooming out past it shows the record at the true scale with
        // empty columns around it (zoom_frame), so neither the STOP press nor a
        // later change silently picks a different s/div.
        if !s.run && self.stored_valid && redraw {
            self.zoom_pending = true;
        }
        s.range = s.range.min(9);
        s.vzoom = if s.range == 0 { s.vzoom.min(2) } else { 0 };
        s.trig_row = s.trig_row.clamp(-10, 290);
        s.runt_row = s.runt_row.clamp(-10, 290);
        s.ttype = s.ttype.min(2);
        s.pcond = s.pcond.min(2);
        s.pwidth = if s.pwidth.is_finite() { s.pwidth.clamp(crate::trigsoft::W_MIN, crate::trigsoft::W_MAX) } else { 1e-3 };
        s.pos = s.pos.clamp(-392, 392);
        s.hpos = s.hpos.clamp(0, COLS as i32);
        self.sync_levels(&mut s);
        // A comparator suspended by misses (hwtrig::note_miss: overdrive, a
        // settling front end, a bad map) gets another chance with a new
        // range / timebase / coupling / edge / mode / trigger type, e.g. the
        // result of AUTO, whose sweep through overdriven ranges collected
        // the misses. Level / position drags do not resume it (a broken map
        // would cost up to three miss frames per drag step).
        let o = &self.s;
        if s.range != o.range || s.vzoom != o.vzoom || s.tb != o.tb || s.ac != o.ac || s.rising != o.rising || s.mode != o.mode || s.ttype != o.ttype {
            self.hw.resume();
        }
        if s.tb != o.tb {
            scope_fast::retry();
        }
        if self.wave {
            // No MCX hardware: the record's scale and coupling are the DMM
            // row's, the probe does not apply; a timebase in another rate
            // band restarts the stream (the app, `take_wave_restart`).
            s.ac = wv().sc.ac;
            s.probe = 1.0;
            self.s = s;
            let fs = wave_fs_for(s.tb);
            if fs != wv().fs {
                wv().fs = fs;
                wv().restart = true;
                wv().live = false;
            }
            self.screen = ((25_000u64 * fs as u64 / TB[s.tb].0.max(1) as u64) as usize).clamp(2, pcap() - 2600);
            self.rec = pcap();
            self.deadline = 0;
            return;
        }
        self.s = s;
        let g = crate::muxprobe::row(GPIO_ROW[s.range]);
        if g[0] != self.last_pc13 {
            self.last_pc13 = g[0];
            self.relay_until = now + 200;
        }
        pin(GPIOC, 13, g[0] != 0);
        pin(GPIOB, 15, g[1] != 0);
        pin(GPIOD, 12, g[2] != 0);
        pin(GPIOD, 13, g[3] != 0);
        pin(GPIOE, 3, !s.ac);
        // Offset PWM (FUN_080302d6): ADC code of 0 V at this position.
        let r = s.range;
        let (g0, g1) = self.gain(r);
        let code_t = g1 - s.pos as f32 * (4.0 * s.vdiv1() / XR[r]) * (g0 - g1) / 141.0 - ztrim()[r] as f32 / 2.0;
        let (o0, o1) = cal_pair(0xA8, r, (730.0, 280.0));
        let ccr = 8800.0 + (code_t - o1) * (11636.0 - 8800.0) / (o0 - o1);
        let ccr = if ccr.is_finite() && ccr > 0.0 { (ccr + 0.5).fmin(20000.0) as u32 } else { 0 };
        unsafe { w32(TIM3 + 0x3C, ccr) };
        let (_, num, den, ppp) = tbr(s.tb);
        self.screen = ((num * COLS as u32 / den / ppp) as usize).max(2);
        // Every linear record is the full CAP: the trigger is searched over all
        // positions that keep a full screen around it (finish), CAP - screen
        // of them instead of the 800-sample refinement window, and Single keeps
        // the full record for the stored-record zoom (stock Single = 65520;
        // `start` sets the length).
        self.deadline = 0;
        // The decoder's log stream was stopped with the acquisition: on.
        if self.log_live {
            self.log_run(now);
        }
    }

    /// The frequency counter (MF > Trigger > Counter): start / stop it as
    /// `fcnt.want` says, hold the comparator at the trigger level and edge,
    /// a new reading every fcnt::GATE_MS. Region C: never while the AD2
    /// stream runs (App::scope_poll); off in the Wave view (no comparator
    /// input there).
    #[inline(never)]
    pub fn fcnt_poll(&mut self, now: u64) {
        let want = self.fcnt.want && !self.wave;
        if want && !self.fcnt.running {
            if self.hw.prepared() {
                // A comparator record in flight: the next start is software.
                return;
            }
            self.hw.keep_tim2 = true;
            self.fcnt.start(self.s.rising, now);
        } else if !want && self.fcnt.running {
            self.fcnt.stop();
            self.hw.idle_tim2();
            self.hw.resume();
            return;
        }
        if self.fcnt.running {
            self.hw.set_level(self.trig_code() as f32, self.s.rising);
            self.fcnt.set_edge(self.s.rising);
            self.fcnt.poll(now);
        }
    }

    /// The stored record's ring view (valid or not).
    fn rec_view(&self) -> Codes {
        if rg().pk {
            return crate::cring::view(rg().off as u32, self.stored_len);
        }
        Codes::new(base(), rg().off, self.stored_len, rg().cap)
    }

    /// A frame of the stored record: the screen from `start`.
    fn frame(&mut self, start: usize, trig: Option<usize>) -> Option<Frame<'static>> {
        self.seq = self.seq.wrapping_add(1);
        Some(Frame { data: self.rec_view().sub(start, start + self.screen), cols: None, trig, fs: self.sample_rate(), seq: self.seq })
    }

    /// A live MCX frame of the stored record (the screen from `start`): the
    /// Auto timeout starts again; a triggered one ends a Single run.
    #[inline(never)]
    fn emit(&mut self, start: usize, trig: Option<usize>) -> Option<Frame<'static>> {
        self.deadline = 0;
        if trig.is_some() && self.s.mode == TrigMode::Single {
            self.s.run = false;
        }
        self.frame(start, trig)
    }

    /// A min / max column frame (ROLL_COLS).
    #[inline(never)] // size
    fn cols_frame(&mut self, fs: u32) -> Option<Frame<'static>> {
        self.seq = self.seq.wrapping_add(1);
        Some(Frame { data: Codes::EMPTY, cols: Some(unsafe { &*core::ptr::addr_of!(ROLL_COLS) }), trig: None, fs, seq: self.seq })
    }

    /// A complete linear record (NDTR = 0, hardware halted): trigger search and
    /// the stock show rule. Returns the start of the visible window and the
    /// trigger when the frame is to be shown, and makes it the stored record
    /// (anchored on the on-screen centre). A record not shown (Normal / Single
    /// without trigger, Auto before its timeout) has replaced the frame shown
    /// before in BUF: it stays the stored record, untriggered and anchored on
    /// its newest screen as a partial one in `freeze`, but not drawn
    /// (`stored_drawn`), so a STOP before the next start keeps it; the next
    /// start drops it.
    fn finish(&mut self, now: u64) -> Option<(usize, Option<usize>)> {
        // A record packed on the way begins with the samples a raw one
        // drops (`lin_pre`): here they go, and it starts `cut` samples
        // after the acquisition (the searches below count from that).
        let cut = if rg().fast { crate::dlog::scope_stale_head(self.sample_rate()) } else { 0 };
        let n = self.rec - cut;
        // Pre-trigger samples: the trigger point lands on column hpos. Every
        // trigger position with a full screen around it is searched (the
        // stock 800-sample window is the refinement around its comparator
        // estimate, not a search range): start = trig - pre >= 0 and
        // start + screen <= pre + win + screen = n.
        let pre = self.screen * self.s.hpos.clamp(0, COLS as i32) as usize / COLS;
        let win = n - self.screen;
        // Single / DIGitize: the trigger point at the trigger position of
        // the whole record (rec_split), not of its first screen.
        let lo = self.rec_split().0.min(pre + win);
        // Pack once here (snapshot_mark), then search in the packed record.
        self.rec_base = cut as u64;
        self.snapshot_mark(cut, n, 0, None, false, 0);
        let data = self.rec_view();
        let trig = if self.gen_src() {
            self.gen_next((cut + lo) as u64).map(|t| t as usize - cut).filter(|&t| t <= pre + win)
        } else if self.ch2_src() {
            self.ch2_next((cut + lo) as u64, (cut + pre + win + 1) as u64).0.map(|t| t as usize - cut)
        } else if self.s.ttype != 0 { self.find_soft(data, lo, pre + win) } else { self.find_trigger(data.sub(lo, pre + win)).map(|i| i + lo) };
        let show = match (trig, self.s.mode) {
            (Some(_), _) => true,
            (None, TrigMode::Auto) => now >= self.deadline,
            // A STOP's capture (stop_req): this complete record.
            (None, _) => self.stop_req,
        };
        if !show {
            self.stored_anchor = n - self.screen / 2;
            self.stored_drawn = false;
            return None;
        }
        let start = trig.map(|t| t - pre).unwrap_or(win / 2);
        if self.stored_valid {
            self.stored_trig = trig;
            self.stored_anchor = (start + self.screen / 2).min(self.stored_len - 1);
        }
        Some((start, trig))
    }

    #[inline(never)] // size
    pub fn sample_rate(&self) -> u32 {
        if self.wave { wave_real_fs(wv().fs) } else { tbr(self.s.tb).0 }
    }

    /// Zoom anchor of the stored record (sample index at the screen centre),
    /// None while running or without a stored record. Taken at touch-down so
    /// a pan is relative to it (`pan_from`).
    pub fn anchor(&self) -> Option<usize> {
        if self.s.run || !self.stored_valid || self.stored_len < 2 {
            return None;
        }
        Some(if self.stored_roll {
            // Roll record: newest sample at the right edge.
            (self.stored_len as u64).saturating_sub(self.zoom_screen(self.s.tb) / 2) as usize
        } else {
            self.stored_anchor
        })
    }

    /// Stopped: show the stored record panned by `cols` screen columns from
    /// anchor `a0` (positive = the trace follows the finger to the right, so
    /// earlier samples come into view); re-rendered on the next poll.
    pub fn pan_from(&mut self, a0: usize, cols: i32) {
        if self.anchor().is_none() {
            return;
        }
        let per = self.zoom_screen(self.s.tb) as i64;
        let len = self.stored_len as i64;
        let a = a0 as i64 - cols as i64 * per / COLS as i64;
        // Clamped where the window stops (zoom_frame: start = anchor -
        // per / 2, at most len - per), so a pan back from an end moves at once.
        let (lo, hi) = if per <= len { (per / 2, len - per + per / 2) } else { (0, len - 1) };
        self.stored_anchor = a.clamp(lo, hi) as usize;
        self.stored_roll = false;
        self.zoom_pending = true;
    }

    /// The stored record (10-bit codes, oldest first), empty without one.
    /// Every frame `poll` returns is a window of it (or, zoomed out past
    /// it, the whole of it), valid until the next acquisition starts (the
    /// next `poll` while running).
    pub fn record(&self) -> Codes {
        if !self.stored_valid || self.stored_len < 2 {
            return Codes::EMPTY;
        }
        self.rec_view()
    }

    /// Stopped: centre the stored record on its trigger point (UF-09
    /// double tap); re-rendered on the next poll.
    pub fn centre_stored(&mut self) {
        if !self.s.run && self.stored_valid {
            if let Some(t) = self.stored_trig {
                self.stored_anchor = t.min(self.stored_len.saturating_sub(1));
                self.stored_roll = false;
                self.zoom_pending = true;
            }
        }
    }

    /// The stored record's sample rate, time-zero index (the trigger point,
    /// else the sample at the screen centre) and whether it triggered.
    pub fn record_info(&self) -> (u32, usize, bool) {
        let t0 = self.stored_trig.unwrap_or(if self.stored_roll { self.stored_len.saturating_sub(1) } else { self.stored_anchor });
        (self.stored_fs, t0, self.stored_trig.is_some())
    }

    /// The timebase (TB index) the stored record was captured at.
    pub fn record_tb(&self) -> usize {
        self.stored_tb as usize
    }

    /// Drag preview: take the position settings (CH1 position, trigger level
    /// row, trigger position) into `s` without touching the hardware or the
    /// acquisition in flight (same clamps as `apply`); the caller applies them
    /// once when the drag ends (../docs/history/scope-lag-fixes.md fix A). Labels and
    /// markers that read `s` follow at once.
    pub fn preview(&mut self, s: Settings) {
        let mut n = self.s;
        n.trig_row = s.trig_row.clamp(-10, 290);
        n.runt_row = s.runt_row.clamp(-10, 290);
        n.pos = s.pos.clamp(-392, 392);
        n.hpos = s.hpos.clamp(0, COLS as i32);
        self.sync_levels(&mut n);
        self.s = n;
    }

    /// The stored record must stay as it is (scope CSV being written, a
    /// host reading it): RUN does not restart the acquisition.
    pub fn held(&self) -> bool {
        self.hold || self.host_read
    }

    /// Roll mode applies to the next acquisition: Roll on, a roll timebase,
    /// and no single record wanted (Single sweep, DIGitize), which captures
    /// a full linear record like the stock Single mode.
    /// The phosphor has BUF's tail for the acquisition to come: wanted
    /// (Persist DPO / HOT) and shown there (no roll, wave view or log).
    fn dpo_eff(&self) -> bool {
        DPO_K != 0 && DPO_WANT.load(core::sync::atomic::Ordering::Relaxed) && !self.roll_ok() && !self.wave && !self.log
    }

    /// The memory's samples below the lowest part in use now (recmem.rs).
    fn room(&self) -> usize {
        if crate::csvlog::fifo_used() {
            recmem::FIFO_AT
        } else if self.ch2_on {
            recmem::STORE_AT
        } else if crate::logger::held() {
            recmem::RING_AT
        } else {
            recmem::ALL
        }
    }

    /// The memory of the record `start` begins: TOP and the phosphor's
    /// cells. True: packed while it comes (scope_fast.rs). (The check here:
    /// dpo_claim is region C, and a record may start while the DMM streams
    /// CH2.)
    pub(self) fn take_mem(&mut self, pk: bool, long: bool, fs: u32) -> bool {
        let room = self.room();
        let on = self.dpo_eff();
        let at = if on { room - DPO_K } else { 0 };
        if at != dpo_at() {
            self.dpo_claim(at);
        }
        let top = if on { at } else { room };
        let fast = long && !pk && fs <= scope_fast::FAST_FS && scope_fast::usable();
        let top = if pk {
            top.min(CAP)
        } else if fast {
            top
        } else if long {
            // The DMA counts to 65 535: the stock's record.
            top.min(65_520)
        } else if on {
            top.min(RUN_K)
        } else {
            CAP
        };
        TOP.store(top, core::sync::atomic::Ordering::Relaxed);
        self.reach(if on { at + DPO_K } else { top });
        fast
    }

    /// The scope's use of the memory ends at `end` from now on: what stood
    /// in the parts below it is gone.
    fn reach(&mut self, end: usize) {
        recmem::REACH.store(end, core::sync::atomic::Ordering::Relaxed);
        if end > recmem::FIFO_AT {
            crate::csvlog::cat_drop();
        }
        if end > recmem::STORE_AT {
            crate::scope_ch2::store().restart();
        }
    }

    /// Only the record's own part from now on (the wave view, the log).
    pub(self) fn own_mem(&mut self) {
        self.dpo_claim(0);
        SHORT_RING.store(0, core::sync::atomic::Ordering::Relaxed);
        TOP.store(CAP, core::sync::atomic::Ordering::Relaxed);
        self.reach(CAP);
        crate::cring::fit(rbn() as u32);
    }

    /// A borrower is about to write from `part` on (recmem.rs): a capture
    /// or the phosphor's cells that reach it end (the next poll starts
    /// again with what is left), a stopped record is shortened to what is
    /// left, around its trigger point.
    pub fn vacate(&mut self, part: Part) -> recmem::Lent {
        if recmem::REACH.load(core::sync::atomic::Ordering::Relaxed) > part as usize {
            self.vacate_now(part as usize);
        }
        recmem::Lent(())
    }

    /// `vacate` may run now: no save or host read of a stopped record that
    /// reaches the part.
    pub fn lendable(&self, part: Part) -> bool {
        !self.held() || recmem::REACH.load(core::sync::atomic::Ordering::Relaxed) <= part as usize
    }

    #[inline(never)] // .cold (link-native.x): a long record or the cells only
    fn vacate_now(&mut self, lim: usize) {
        let own = !self.wave && !self.log && !self.lent;
        if own && self.busy {
            self.halt();
            self.stored_valid = false;
            self.deadline = 0;
        }
        if dpo_at() + DPO_K > lim {
            self.dpo_claim(0);
        }
        // The stored record's end (packed).
        let r = rg();
        if own && self.stored_valid && !r.pk && r.cap * 5 > lim * 8 {
            let keep = lim * 2 / 20 * packring::BLK;
            let mid = self.stored_trig.unwrap_or(self.stored_anchor);
            let from = mid.saturating_sub(keep / 2).min(self.stored_len.saturating_sub(keep));
            // SAFETY: the stopped record's ring (`start`), nothing writes it.
            let (skip, len) = unsafe { packring::shorten(base(), r.off, self.stored_len, r.cap, from, keep) };
            (r.off, r.cap) = (0, keep);
            self.stored_len = len;
            self.stored_anchor = self.stored_anchor.saturating_sub(skip).min(len.saturating_sub(1));
            self.stored_trig = self.stored_trig.and_then(|t| t.checked_sub(skip)).filter(|&t| t < len);
            let k = skip as f64;
            self.stored_t0 = self.stored_t0.map(|t| t.wrapping_add((k * self.t_step as f64) as u64 as u32));
            if let Some(g) = &mut self.stored_gen {
                g.t0 = crate::gen::wrap(g.t0 + k * g.s, g.q);
            }
            self.stored_valid = len >= 2;
            self.rec_gen = self.rec_gen.wrapping_add(1);
            self.refresh();
        }
        self.reach(lim);
    }

    /// Give the phosphor its cells from slot `at` (0: none); the stored
    /// record is gone.
    #[inline(never)] // .cold (link-native.x): a Persist change only
    fn dpo_claim(&mut self, at: usize) {
        if DPO_K == 0 || dpo_at() == at {
            return;
        }
        DPO_AT.store(at, core::sync::atomic::Ordering::Relaxed);
        DPO_GEN.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        // The painter lets go of the old cells now, not at its next frame.
        crate::scope_dpo::attach(None);
    }

    /// The page's Persist DPO / HOT (each pass): a change restarts a
    /// running acquisition, so `start` moves the tail.
    pub fn dpo_want(&mut self, on: bool) {
        DPO_WANT.store(on, core::sync::atomic::Ordering::Relaxed);
        if self.dpo_eff() != self.dpo_mem() && self.s.run && self.busy && !self.stop_req && !self.one_shot && !self.wave && !self.log && !self.lent {
            self.halt();
        }
    }

    /// The digital phosphor's further screens of one record: the next
    /// triggered screen after `prev` (the frame just emitted or the screen
    /// this returned before), at least a screen later, with the trigger
    /// point at the same column. Edge trigger on CH1 only; None: no more
    /// (or `prev` is not a part of the record: a roll / columns frame).
    #[inline(never)] // .cold (link-native.x): the search itself is find_trigger
    pub fn dpo_next(&self, prev: &Codes) -> Option<Codes> {
        if self.s.ttype != 0 || self.gen_src() || self.ch2_src() || self.wave {
            return None;
        }
        let rec = self.rec_view();
        let at = rec.offset_of(prev)?;
        let pre = self.screen * self.s.hpos.clamp(0, COLS as i32) as usize / COLS;
        let lo = at + self.screen + pre;
        let hi = (rec.len() + pre).checked_sub(self.screen)?;
        if lo >= hi {
            return None;
        }
        let t = self.find_trigger(rec.sub(lo, hi))? + lo;
        Some(rec.sub(t - pre, t - pre + self.screen))
    }

    /// The phosphor's tail is claimed (the page draws from its counts).
    pub fn dpo_mem(&self) -> bool {
        dpo_at() != 0
    }

    fn roll_ok(&self) -> bool {
        self.roll && self.s.tb >= TB_ROLL && self.s.mode != TrigMode::Single && !self.one_shot
    }

    /// Roll display active (running, timebase in the roll range).
    pub fn rolling(&self) -> bool {
        self.s.run && self.roll_ok()
    }

    /// Record bar (stock 2.3, FUN_0802d1c6) while stopped: the stored
    /// record's extent in screen widths relative to the shown window (0..1 =
    /// the screen: start = -(window start) / window, end = (record length -
    /// window start) / window; "[" drawn when 0 <= start < 1, "]" when end <=
    /// 1); (0, 1) while running or without a record.
    pub fn record_frac(&self) -> (f32, f32) {
        if self.s.run || !self.stored_valid || self.stored_len < 2 {
            return (0.0, 1.0);
        }
        let len = self.stored_len as f32;
        let want = self.zoom_screen(self.s.tb) as f32;
        let w0 = if self.stored_roll {
            len - want
        } else if want <= len {
            (self.stored_anchor as f32 - (want / 2.0) as u32 as f32).fclamp(0.0, len - want)
        } else {
            self.stored_anchor as f32 - (want / 2.0) as u32 as f32
        };
        (-w0 / want, (len - w0) / want)
    }

    /// Ask for one re-render of the stored record while stopped (a scope view
    /// was (re)drawn, or its trace cache was invalidated). No-op while running.
    #[inline(never)] // size
    pub fn refresh(&mut self) {
        if !self.s.run && self.stored_valid {
            self.zoom_pending = true;
        }
    }

    /// As `refresh`, but only when the screen shows a window of the stored
    /// record (new CH2 samples for it): not after a STOP mid-acquisition,
    /// whose frozen frame stays until a zoom / pan.
    pub fn refresh_shown(&mut self) {
        if !self.off_record {
            self.refresh();
        }
    }

    /// Settings the stored record was captured with (the scope CSV header).
    pub fn record_settings(&self) -> Settings {
        self.stored_s
    }

    /// The stored record's trigger level and runt level (volts / SI) and
    /// V/div at the probe tip / the jacks (the current probe, as `volts`).
    pub fn record_levels(&self) -> (f32, f32, f32) {
        let vd = if self.wave { self.stored_wvd } else { self.stored_vdiv * self.s.probe };
        (self.stored_tv, self.stored_rv, vd)
    }

    /// Fastest timebase usable now: stopped with a record, the fastest whose
    /// window still holds `ZOOM_MIN` samples of it (`zoom_floor`), else the
    /// range's minimum.
    pub fn tb_floor(&self) -> usize {
        let lo = if self.wave { WAVE_TB_MIN } else { TB_MIN };
        if self.s.run || !self.stored_valid || self.stored_fs == 0 {
            return lo;
        }
        zoom_floor(lo, self.stored_fs)
    }

    /// Poll: start / finish frames. Returns the visible window when ready.
    /// Tracks the run-state chip: a live frame sets T'D / AUTO (RUN in
    /// roll); Normal / Single fall back to WAIT when nothing triggered for a
    /// timeout plus a screen (stock Normal expiry: status WAIT).
    pub fn poll(&mut self, now: u64) -> Option<Frame<'static>> {
        self.poll_src(now, None)
    }

    /// `poll` with the wave source (source DMM: the record comes from
    /// `src`; None there = nothing new).
    pub fn poll_src(&mut self, now: u64, src: Option<&mut dyn WaveSource>) -> Option<Frame<'static>> {
        let live = self.s.run;
        let f = self.poll_frame(now, src);
        // DIGitize: the first record frame ends the run (as Single does on
        // its trigger; the frame is the stored record, the DMA is idle).
        if live && self.one_shot && f.as_ref().is_some_and(|fr| fr.cols.is_none() && fr.data.len() > 0) {
            self.one_shot = false;
            self.stop_req = false;
            self.s.run = false;
        }
        if live {
            match &f {
                Some(fr) => {
                    self.last_frame = now;
                    self.set_status(if fr.cols.is_some() { 3 } else if fr.trig.is_some() { 2 } else { 1 });
                }
                None => {
                    if self.status == 2 && self.s.mode != TrigMode::Auto {
                        let screen_ms = self.screen as u64 * 1000 / self.sample_rate().max(1) as u64;
                        if now >= self.last_frame + self.auto_timeout() + screen_ms {
                            self.set_status(0);
                        }
                    }
                }
            }
        }
        f
    }

    #[inline(never)] // size
    fn poll_frame(&mut self, now: u64, src: Option<&mut dyn WaveSource>) -> Option<Frame<'static>> {
        if self.lent {
            return None;
        }
        if !self.s.run {
            // Stopped: re-render the stored record (stock STOP "keeps redrawing
            // the stored record", §4) once per change (zoom_pending: a settings
            // change, or `refresh` from a view redraw). Nothing is recomputed
            // while nothing changes, whatever view is shown.
            if self.stored_valid && self.zoom_pending {
                self.zoom_pending = false;
                return self.zoom_frame();
            }
            return None;
        }
        if self.wave {
            return src.and_then(|s| self.wave_frame(now, s));
        }
        self.acquire(now)
    }

    /// The MCX acquisition (running, or a STOP's capture): start / finish
    /// records, the visible window when one is ready.
    #[inline(never)] // size
    fn acquire(&mut self, now: u64) -> Option<Frame<'static>> {
        if !self.powered || now < self.relay_until {
            return None;
        }
        if !self.busy {
            if self.hold_restart {
                return None;
            }
            if !self.gen_ready(now) {
                return None;
            }
            self.start();
            rg().t = now;
            self.hw_t0 = now;
            self.st_poll = now;
            if self.deadline == 0 {
                // Auto: untriggered frame after the stock timeout. A STOP's
                // capture: the time of its record (rec_split) + 0.5 s, then
                // it ends with what is in (hw_poll / stream_poll): at most
                // the screen's time + 1 s after the STOP.
                // Single / DIGitize: the timeout counts from the end of
                // the pre-trigger part (0.5 s at 100 ms/div).
                let (p, q) = self.rec_split();
                let ms = |n: usize| (n as u32 * 1000 / self.sample_rate().max(1)) as u64;
                self.deadline = now
                    + if self.stop_req {
                        ms(p + q) + 500
                    } else if self.one_shot || self.s.mode == TrigMode::Single {
                        ms(p) + self.auto_timeout()
                    } else {
                        self.auto_timeout()
                    };
            }
            // A short comparator record: arm and wait for it in this pass.
            if !(self.hw_mode && Self::short()) {
                return None;
            }
        }
        if self.rolling {
            return self.roll_poll(now);
        }
        if self.hw_mode {
            return self.hw_poll(now);
        }
        if self.stream {
            return self.stream_poll(now);
        }
        if rg().pk {
            if !self.pk_drain(now) {
                self.halt();
                return None;
            }
            if self.roll_written < self.rec as u64 {
                return None;
            }
        } else if rg().fast {
            match self.fast_n() {
                None => {
                    self.halt();
                    return None;
                }
                Some(n) if n < self.rec as u64 => return None,
                _ => {}
            }
        } else if unsafe { r32(S4 + 0x04) } != 0 {
            return None;
        }
        self.halt();
        // The shown frame becomes the stored record (trigger + on-screen centre
        // remembered so a later zoom stays on this feature).
        let (start, trig) = self.finish(now)?;
        self.emit(start, trig)
    }

    /// Samples of the stored record that fill the 400 px screen at timebase
    /// `tb`, using the sample rate the record was captured at. Equivalent to the
    /// stock stored-record re-render (§3): the s/div changes while fs is fixed,
    /// so the window = screen(tb) * stored_fs / fs(tb) (integer, no f32).
    /// Saturates at u32::MAX samples (zooming a 50 MS/s record out to 50 s/div
    /// asks for ~2.5e10); zoom_frame works in u64 with any value.
    fn zoom_screen(&self, tb: usize) -> u64 {
        let (fs_tb, num, den, ppp) = tbr(tb);
        let screen = (num * COLS as u32 / den / ppp).max(2) as u64;
        (screen * self.stored_fs as u64 / fs_tb.max(1) as u64).clamp(2, u32::MAX as u64)
    }

    /// Re-render a window of the stored record at the current timebase, anchored
    /// on the feature that was on screen when acquisition stopped (a roll record
    /// on its newest sample at the right edge, as it was displayed).
    fn zoom_frame(&mut self) -> Option<Frame<'static>> {
        if !self.stored_valid || self.stored_len < 2 || self.stored_fs == 0 {
            return None;
        }
        self.off_record = false;
        let len = self.stored_len;
        let want = self.zoom_screen(self.s.tb);
        if want <= len as u64 {
            let want = want as usize;
            let start = if self.stored_roll {
                len - want
            } else {
                self.stored_anchor.saturating_sub(want / 2).min(len - want)
            };
            let trig = self.stored_trig.and_then(|t| t.checked_sub(start).filter(|_| t < start + want));
            self.seq = self.seq.wrapping_add(1);
            return Some(Frame { data: self.rec_view().sub(start, start + want), cols: None, trig, fs: self.stored_fs, seq: self.seq });
        }
        // The screen spans more time than was captured: draw the record at its
        // true scale as per-column min/max (the roll-frame format) with empty
        // columns where there is no data, instead of stretching it to 400 px.
        // f32 column edges: exact up to 2^24 samples, and beyond that a column
        // spans >= 40 K samples (> the whole record), so rounding is invisible.
        let step = want as f32 / COLS as f32;
        let w0 = if self.stored_roll { len as f32 - want as f32 } else { self.stored_anchor as f32 - (want / 2) as f32 };
        let rec = self.rec_view();
        let cols = unsafe { &mut *core::ptr::addr_of_mut!(ROLL_COLS) };
        for (i, c) in cols.iter_mut().enumerate() {
            let af = w0 + i as f32 * step;
            let bf = af + step;
            *c = (u16::MAX, u16::MAX);
            if bf <= 0.0 || af >= len as f32 {
                continue; // no data in this column
            }
            // A negative left edge saturates to 0 in the cast.
            let a = af as usize;
            let b = (bf as usize).max(a + 1).min(len);
            *c = rec.min_max(a, b);
        }
        self.cols_frame(self.stored_fs)
    }

    /// As find_trigger, but the crossing closest to index `near` (the
    /// comparator's estimate) instead of the first one.
    fn find_trigger_near(&self, d: Codes, near: usize) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut from = 0;
        while from < d.len() {
            let Some(i) = self.find_trigger(d.sub(from, d.len())).map(|i| i + from) else { break };
            if best.is_some_and(|b| b.abs_diff(near) <= i.abs_diff(near)) {
                break; // crossings only get farther from here on
            }
            best = Some(i);
            from = i + 1;
        }
        best
    }

    /// Stock software trigger: beyond the hysteresis band (code -+ 2) on the
    /// far side, then the first sample across the level.
    fn find_trigger(&self, d: Codes) -> Option<usize> {
        d.edge(self.trig_code(), self.s.rising)
    }
}

// ------------------------------------------------------- source DMM (wave)
//
// The wave view (docs/dmm-input-scope-feasibility.md 5.2, TODO (A)): the
// record is the HY3131 AD2 stream of the DMM's AC row, drained every poll
// from the logger ring into BUF as a continuous circular record (10-bit
// codes, trigsoft::ad2_code10), so the pre-trigger history is always there
// and nothing is lost between frames (the ring holds 2048 samples, 213 ms
// at 9600 S/s, against main-loop passes of <= 25 ms). The trigger is
// detected per sample in the stream ISR (trigsoft::Stream, the same edge /
// pulse / runt rules as the MCX software search) and reported as sample
// indices: no dead time. Frames are linear windows of BUF (rotated so the
// oldest sample is at 0), so the renderer, the measurements, the stored
// record (STOP, zoom, CSV) and roll work as for the MCX record.
/// Debug: latch word, record DMA count left, first sample, GPIOB IDR.
#[cfg_attr(not(feature = "dbg-diag"), allow(dead_code))]
pub fn debug() -> [u32; 4] {
    unsafe {
        [
            core::ptr::read_volatile(core::ptr::addr_of!(LATCH[0])),
            r32(S4 + 0x04),
            core::ptr::read_volatile(recmem::at(0)) as u32,
            r32(GPIOB_IDR),
        ]
    }
}
