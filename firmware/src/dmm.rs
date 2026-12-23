//! Multimeter engine: a port of the stock measurement behaviour.
//! Sources: stock/re/analysis/hy3131_v2_6.h (bus, config rows, calibration
//! layout) and dmm_v2_6.h (per-mode formulas, filters, settle deadlines,
//! autorange, display formats). Stock field names in comments (m+x, S+x).
//!
//! Modes (HY3131 config tables): 0 ACV, 1 DCV, 2 ACmV, 3 DCmV, 4..6 AC A/mA/uA,
//! 7..9 DC A/mA/uA, 10 ohm, 11 continuity, 12 diode, 13 capacitance,
//! 14 frequency, 15 temperature. AC+DC (stock sub-mode m+5 == 2, offered by
//! the stock only for model byte != 0, here on every model) alternates the
//! HY3131 between the AC and the DC mode of the same quantity (`acdc`).
//!
//! Counts: always the DM40C (60000-count) limits, whatever the model byte says
//! (COUNTS_MODEL). The model byte itself (`model()`) still identifies the
//! instrument (About page, BT name / cmd 00).

use crate::num::F32Ops;
use core::ptr::read_volatile;

use crate::clock::Clock;
use crate::fastvos::{self, Fast};
use crate::hy3131 as hy;
use crate::hy3131_tables::*;
use crate::mmio::{modify32, w32};
use crate::sentinel::{self, Alert, Kind, Sentinel};

/// Power meter (function 18): docs/power-meter-and-misconnect.md section 3.
#[path = "powermeter.rs"]
pub mod pw;
#[path = "acdctr.rs"]
pub mod acdctr;
use acdctr::{self as tr, TrEnt};
/// AC+DC methods B / C (DBG:ACDC:METH): only with the feature `acdc-meth`
/// (Cargo.toml); without it method A (the stock alternation) is all there
/// is and the hooks below are empty.
#[cfg(feature = "acdc-meth")]
#[path = "acdcm.rs"]
pub mod am;
#[cfg(not(feature = "acdc-meth"))]
mod am {
    use super::*;
    impl Dmm {
        #[inline(always)]
        pub(super) fn am_on(&self) -> bool {
            false
        }
        #[inline(always)]
        pub(super) fn am_enter(&mut self) {}
        #[inline(always)]
        pub(super) fn am_mode(&mut self) -> bool {
            false
        }
        #[inline(always)]
        pub(super) fn am_row(&mut self, cfg: &[u8; hy::CFG_LEN]) -> [u8; hy::CFG_LEN] {
            *cfg
        }
        #[inline(always)]
        pub(super) fn am_ref(&mut self, _: &mut Clock, _: f32, _: f32, _: u8, _: &'static str, _: f32, _: (u8, i8)) -> Option<Reading> {
            None
        }
        #[inline(always)]
        pub(super) fn poll_am(&mut self, _: &mut Clock, _: u64) -> Option<Reading> {
            None
        }
    }
}
#[cfg(all(target_os = "none", feature = "dbg-src"))]
#[path = "dbgsrc_dmm.rs"]
pub mod src;
/// DBG:SRC is firmware only (the host tests that include dmm.rs get it
/// off) and needs the feature `dbg-src` (not default on
/// test/scope-chain-0.4, Cargo.toml): without it DBG:SRC is an unknown
/// header.
#[cfg(not(all(target_os = "none", feature = "dbg-src")))]
mod src {
    pub fn active() -> bool {
        false
    }
    pub fn row(_: u8, _: usize) -> Option<[u8; super::hy::CFG_LEN]> {
        None
    }
    impl super::Dmm {
        pub(super) fn poll_src(&mut self, _: u64) -> Option<super::Reading> {
            None
        }
    }
}
/// `impl Dmm` by subject; what they share is here.
#[path = "dmm_set.rs"]
mod set;
#[path = "dmm_comp.rs"]
mod comp;
#[path = "dmm_guard.rs"]
mod guard;
#[path = "dmm_va.rs"]
mod va;
#[path = "dmm_ohm.rs"]
mod ohm;
#[path = "dmm_freq.rs"]
mod freq;
#[path = "dmm_cap.rs"]
mod cap;
use pw::Pw;
/// OCOMP (offset-compensated ohms): the phase plan and the arithmetic;
/// the glue is `Dmm::oc_step`.
#[path = "ocomp.rs"]
pub mod ocomp;

const GPIOA: u32 = 0x4002_0000;
const GPIOC: u32 = 0x4002_0800;
const GPIOE: u32 = 0x4002_1000;

/// Settings record in internal flash (read only): u16 crc, u16 ~crc,
/// u32 version = 1, data. DMM calibration at record offset 0x168.
const SETTINGS: u32 = 0x080C_0000;
const CAL: u32 = SETTINGS + 0x168;

/// A RAM copy of the record's first REC_LEN bytes (the stock record is 800),
/// made once at start-up (`load_record`, main.rs, before the App): the
/// record is in the slow flash bank (not zero-wait: a load stalls the AD2
/// stream ISR ~21.8 us, device c92b605), and its readers run while a stream
/// may (`ad2_scale` per Wave view frame / LOG:SCALe?, the scope's gain /
/// offset pairs, hwtrig's map: emu/regionc.py data watch, 2026-10-23).
/// opendm40 never writes the record. Before the copy (and in the host tests)
/// the flash is read.
/// TCM .bss (CPU only; was .sram_bss until the SRAM audit, docs/native-boot.md).
const REC_LEN: usize = 0x400;
static REC_COPY: [core::sync::atomic::AtomicU32; REC_LEN / 4] = [const { core::sync::atomic::AtomicU32::new(0) }; REC_LEN / 4];
static REC_LOADED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Start-up: copy the record (see REC_COPY). A record whose CRC does not
/// match is copied as erased flash (all 0xFF), as the stock treats it (it
/// falls back to its calibration defaults, model-variants.md "Bad CRC"):
/// the version word is then not 1 (`cal_ok`), every float is a NaN, so
/// every reader (`cal`, the scope's `cal_pair`, hwtrig) takes its default.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
pub fn load_record() {
    for (i, w) in REC_COPY.iter().enumerate() {
        w.store(unsafe { read_volatile((SETTINGS + 4 * i as u32) as *const u32) }, core::sync::atomic::Ordering::Relaxed);
    }
    let ok = rec_crc_ok(|i| REC_COPY[i].load(core::sync::atomic::Ordering::Relaxed));
    REC_CRC_OK.store(ok, core::sync::atomic::Ordering::Relaxed);
    if !ok {
        for w in REC_COPY.iter() {
            w.store(u32::MAX, core::sync::atomic::Ordering::Relaxed);
        }
    }
    REC_LOADED.store(true, core::sync::atomic::Ordering::Release);
}

/// End of the CRC-covered bytes: the stock record is 800 bytes, the CRC
/// covers bytes 4..0x320 (model-variants.md, the Record table).
pub const REC_CRC_END: usize = 0x320;
static REC_CRC_OK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

/// Whether the record copied at start-up passed its CRC (true before the copy).
pub fn rec_crc_ok_at_boot() -> bool {
    REC_CRC_OK.load(core::sync::atomic::Ordering::Relaxed)
}

/// `word(i)` = the record's little-endian word i. Word 0 holds the CRC-16
/// (poly 0x8005, init 0xFFFF, MSB first, no final XOR) of bytes
/// 4..REC_CRC_END in its low half and the complement in its high half.
pub fn rec_crc_ok(word: impl Fn(usize) -> u32) -> bool {
    let mut c = 0xFFFFu16;
    for i in 1..REC_CRC_END / 4 {
        for b in word(i).to_le_bytes() {
            c ^= (b as u16) << 8;
            for _ in 0..8 {
                c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
            }
        }
    }
    let w0 = word(0);
    w0 & 0xFFFF == c as u32 && w0 >> 16 == (!c) as u32
}

/// The record's word at byte offset `off` (4-aligned), from the copy.
#[inline(never)] // size
pub fn rec_u32(off: u32) -> u32 {
    match REC_COPY.get(off as usize / 4) {
        Some(w) if REC_LOADED.load(core::sync::atomic::Ordering::Acquire) => w.load(core::sync::atomic::Ordering::Relaxed),
        _ => unsafe { read_volatile((SETTINGS + off) as *const u32) },
    }
}

/// Model index used for the counts-dependent limits: 0 = DM40A (40000 counts),
/// 1 = DM40B (50000), 2 = DM40C (60000). The stock picks FACTOR/OVER by the
/// calibration model byte (dmm_v2_6.h:297-299, hy3131_v2_6.h:147-155); the HY3131
/// setup is identical for all three, so opendm40 always uses the DM40C values.
/// Set to `self.model` in factor()/over() to restore the stock behaviour.
const COUNTS_MODEL: u8 = 2;
const FACTOR: [f32; 3] = [4.0, 5.0, 6.0];
const OVER: [f32; 3] = [1.05, 1.04, 1.03];
const AD1_DIV: f32 = 8_388_606.0;
const K_ACV: [f32; 4] = [10.0, 100.0, 1000.0, 10000.0];
const MV_DIV: [f32; 2] = [10.0, 1.0]; // also the A op gain
const DEC4: [f32; 4] = [1.0, 10.0, 100.0, 1000.0];
const SHUNT: [f32; 3] = [0.01, 0.0005, 4.75e-5]; // ohm / kohm / Mohm
const OHM_RREF: [f32; 7] = [0.1, 1.0, 10.0, 100.0, 1000.0, 10000.0, 63000.0];
const OHM_DEC: [f32; 7] = [0.01, 0.1, 1.0, 10.0, 100.0, 1000.0, 10000.0];
const CAP_DEC: [f32; 8] = [0.001, 0.01, 0.1, 1.0, 10.0, 100.0, 1000.0, 10000.0];
const CAP_WIN: [f32; 8] = [0.0008, 0.0002, 0.0001, 0.0001, 0.0001, 3.0, 30.0, 200.0];
const CAP_K: [f32; 8] = [1020.0, 1003.0, 102.7, 10.68, 1.5, 4.06, 41.0, 400.0];
const CAP_R21: [u8; 3] = [0xDC, 0xCC, 0xBB];
/// Capacitance's lowest range (owner 2026-10-30): the stock's 6 nF (r0)
/// and 60 nF (r1) rows are byte-identical (CFG, the same RC oscillator);
/// they differ only in CAP_K (1020 / 1003 kohm), CAP_WIN and the per-range
/// cal gain (0x170 / 0x174, equal on the dumped unit: 1.0183). One "60 nF"
/// range on r1's constants, with 3 decimals below 6 nF (`cap_val`) as r0
/// had. That r1's K is the better one for small C is INFERRED (r0's is 1.7 %
/// higher, so a < 6 nF reading is 1.7 % lower than the stock's r0 value).
const CAP_R_MIN: i8 = 1;
/// Ramp ranges: a poll's |dV| below this (mV) is no ramp (poll_cap, #74).
const CAP_DV_MIN: f32 = 0.05;
/// Polls without a ramp (255 ms each) before poll_cap decides open / short.
const CAP_IDLE_N: u8 = 5;
/// No ramp with the node below this (mV, after the discharge): a short.
const CAP_SHORT_MV: f32 = 30.0;
/// Ramp ranges: slope samples over the range in a row before one range up
/// (`poll_cap`).
const CAP_EARLY_N: usize = 2;
/// A slope sample counts towards a step up only within this share of the
/// one before (the absorption's falling early slope does not).
const CAP_STEADY: f32 = 0.02;
/// Polls over the range (running median) after which one step up comes
/// regardless of the slope's steadiness (~2 s).
const CAP_OVER_MAX: u8 = 8;
/// Ramp ranges: one poll's own slope over this share of the range steps up
/// at once, steady or not (owner 2026-10-30: the absorption kept the
/// slope unsteady, ~1 mF waited CAP_OVER_MAX polls on 600 uF).
const CAP_JUMP: f32 = 1.5;
/// Only on 600 uF (device 6f3f0b79, ~1 mF charged: one noisy 6 mF poll
/// read > 9 mF and hopped to 60 mF and back, the first final 10 s later),
/// and from its `cap_jumpn`-th ramp poll on (default 0: from the first;
/// the no-final-value runs a wait of 4 was for came from the narrow
/// comparator swing, `CAP_WIDEN`, device 19b6e3b7).
/// DBG:CAP:JUMPN sets it (RAM only).
static CAP_JUMPN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub fn cap_jumpn() -> u32 {
    CAP_JUMPN.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_jumpn(n: u32) {
    CAP_JUMPN.store(n.min(255), core::sync::atomic::Ordering::Relaxed);
}
/// The step's target: the smallest range whose 0.9 x full scale holds the
/// slope's C over this (the absorption reads an electrolytic high right
/// after the discharge: device 832f89a4, ~1 mF read 1.5 mF and more;
/// the emulator's capda 0.6 model up to 2.5x), at least one range up.
const CAP_JUMP_DA: f32 = 2.5;
/// Ramp range steps without a value after which AUTO goes to 60 nF.
const CAP_HOPS_MAX: u8 = 4;
/// Ramp ranges: the most polls kept for the first value (two half ramps).
const CAP_HALF_MAX: usize = 32;
/// Ramp ranges: the polls whose median is the value (`poll_cap`).
const CAP_RING: usize = 6;
/// Ramp ranges: polls of one long ramp after which the value is final
/// without the directions' ratio.
const CAP_NORATIO_N: usize = 24;
/// The ramp comparator class (R21 threshold) for accuracy: 2. Device
/// cc1728f4, ~1 mF, 25 s each: class 1 (the smallest swing) 992.5 uF sigma
/// 0.38 %, class 2 998.0 / 0.36 %, class 3 999.9 / 0.32 %, the stock's
/// choice 994.0 / 0.58 %; class 2 turns more often than 3 (the stock
/// picks 3 for ~1 mF on 6 mF: a turn every 3 s). DBG:CAP:CLASS: 0 adaptive
/// (CAP_CLASS_FAST, then this), 1..3 fixed, 4 the stock's choice from the slope. RAM only.
pub const CAP_CLASS_AUTO: u8 = 2;
/// Adaptive (DBG:CAP:CLASS 0): every new range / capacitor starts with
/// this class (was 1 for a fast first value; the 50 ms fits want half
/// ramps of 5 samples and more: class 1 swung 11 .. 15 mV on the device).
pub const CAP_CLASS_FAST: u8 = 2;
const CAP_AGREE_N: u8 = 4;
/// Ramp ranges: the AD1 samples of one half ramp (every 50 ms; the ramp
/// rows convert every 50 ms) for a line fit (`CapSeg`).
const CAP_SEG_MAX: usize = 48;
/// The samples after a turn left out of the next fit (device a3aabc98,
/// ~1 mF on 6 mF: the slope ~4 % steeper in the first poll after a turn,
/// the half ramps' fits read 955 .. 981 uF where the polls read ~990).
const CAP_SEG_SKIP: u8 = 3;
/// The ramp's poll period: under the 50 ms conversion, so each sample is
/// read as it comes (`ad1` waits for it), its time the read's (at 50 ms
/// the read drifted against the conversions, the fits read ~1.5 % low on
/// the device, a3aabc98).
const CAP_SEG_MS: u64 = 35;
/// The samples at a ramp's start left out (device, 1 mF after the
/// discharge: the first half ramp read 1026 uF, the next ones ~981; the
/// absorption's recovery, INFERRED).
const CAP_SEG_SKIP0: u8 = 8;
/// The fewest samples for a fit.
const CAP_SEG_MIN: usize = 5;
/// A turn: the ramp back from its last extreme by this much.
const CAP_SEG_HYST_MV: f32 = 1.0;
/// Final: two pair values in a row within CAP_SEG_AGREE, or the last up
/// and down half ramps within CAP_SEG_DU.
const CAP_SEG_AGREE: f32 = 0.01;
const CAP_SEG_DU: f32 = 0.05;
/// Ramp ranges: a comparator frequency (kHz) over this is a half ramp of
/// under ~6 samples (device, class 2: 1 mF on 6 mF 0.5 Hz, 5 uF 50 Hz).
const CAP_FAST_KHZ: f32 = 0.0015;
/// The 255 ms poll's rules run when this long has passed since the last.
const CAP_POLL_MS: u64 = 230;
/// The discharge's line fit is final from CAP_DIS_FIN_MS on, once it moved
/// less than CAP_DIS_FIN_AGREE in CAP_DIS_FIN_STEP_MS (device, ~1 mF from
/// 3 V: 1069 uF at 0.4 s, 1031 .. 1020 from 0.6 s).
const CAP_DIS_FIN_MS: u64 = 400;
const CAP_DIS_FIN_STEP_MS: u64 = 200;
const CAP_DIS_FIN_AGREE: f32 = 0.015;
/// Ramp ranges: a full ring (CAP_RING polls, both directions) whose middle
/// four are within this share of its median is final without the
/// directions' ratio (one poll each side may be off: device, ~1 mF on 6 mF,
/// dV 10.27 .. 10.76 mV per poll).
const CAP_RING_AGREE: f32 = 0.02;
/// Ramp ranges: a poll whose dV is under this share of the full-poll dV
/// (`cap_dv_ref`) holds a comparator turn (a part of the poll each way;
/// device 19b6e3b7, ~1 mF on 6 mF: 1 .. 5 mV among 10.5, often in the poll
/// after the one where the comparator bit turned): left out of the value,
/// the slope median and the range steps.
const CAP_PART: f32 = 0.7;
/// Adaptive class: a full-poll dV of this share of the ramp's swing (V
/// between the last two turns) or more: the next wider class at once (the
/// same device run: class 1 turned between -20 and -35 mV, every 1 .. 2
/// polls, no final value in 14 s; ~60 mV wide on a clean start).
const CAP_WIDEN: f32 = 0.5;
/// The polls whose dV `cap_dv_ref` looks at.
const CAP_DVH: usize = 6;
/// The direction ratios stay within 1 +- this.
const CAP_RATIO_MAX: f32 = 0.03;
pub const CAP_CLASS_STOCK: u8 = 4;
static CAP_CLASS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
pub fn cap_class() -> u8 {
    CAP_CLASS.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_class(k: u8) {
    CAP_CLASS.store(k.min(4), core::sync::atomic::Ordering::Relaxed);
}
/// The discharge current (uA) for the estimate from the discharge slope:
/// INFERRED from one capacitor (device c4aea8d0 / 1cba8507, ~0.996 mF:
/// 0.376 V/s over 240 points at 25 ms, 0.381 .. 0.386 at 255 ms);
/// DBG:CAP:IDIS sets it (RAM only).
static CAP_IDIS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(375);
#[inline(never)] // size
pub fn cap_idis() -> u32 {
    CAP_IDIS.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_idis(ua: u32) {
    CAP_IDIS.store(ua.clamp(1, 100_000), core::sync::atomic::Ordering::Relaxed);
}
/// The discharge's poll period (ms; the row's AD1 converts every 25 ms,
/// R22 0x13; 50 for an earlier grey value than 255) and the node voltage
/// that ends it (mV): DBG:CAP:DISMS / DBG:CAP:DISEND (RAM only).
static CAP_DIS_MS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(50);
static CAP_DIS_END: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(30);
pub fn cap_dis_ms() -> u32 {
    CAP_DIS_MS.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_dis_ms(ms: u32) {
    CAP_DIS_MS.store(ms.clamp(25, 1000), core::sync::atomic::Ordering::Relaxed);
}
pub fn cap_dis_end() -> u32 {
    CAP_DIS_END.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_dis_end(mv: u32) {
    CAP_DIS_END.store(mv.clamp(1, 1300), core::sync::atomic::Ordering::Relaxed);
}
/// The discharge (owner 2026-10-30: discharge faster): DBG:CAP:DISMODE 0
/// the stock row (constant current, OP3 servo, SMODE 1110, SFUVR 2 = VDS15
/// / VDS3), 1 (default) the same row with OP3's reference SFUVR =
/// DBG:CAP:DISREF (3..6: AGNDP9..6 / AGNDN9..6 per the datasheet table;
/// the current per step in CAP_IDIS_REF). Mode 1 only for a charged
/// capacitor (the node at the AD1 clamp) whose voltage, read on the DC V
/// 60 V row, is within CAP_DIS_SAFE_V; back to 0 when the node rises or
/// after CAP_DIS_EXP_MS. (SMODE 0001, SGND, did not discharge: device
/// 138d145f, 1.2016 -> 1.1977 V in 5 s.) RAM only.
static CAP_DISMODE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
static CAP_DISREF: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(3);
pub fn cap_dismode() -> u32 {
    CAP_DISMODE.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_dismode(m: u32) {
    CAP_DISMODE.store(m.min(1), core::sync::atomic::Ordering::Relaxed);
}
pub fn cap_disref() -> u32 {
    CAP_DISREF.load(core::sync::atomic::Ordering::Relaxed)
}
pub fn set_cap_disref(k: u32) {
    CAP_DISREF.store(k.clamp(2, 6), core::sync::atomic::Ordering::Relaxed);
}
const CAP_DIS_SAFE_V: f32 = 5.0;
const CAP_DIS_EXP_MS: u64 = 60_000;
/// The discharge also ends when the node, below CAP_STALL_MV, falls less
/// than CAP_STALL_DV_MV in CAP_STALL_MS (device 138d145f: flat at 33.6 ..
/// 34.0 mV for many seconds, above the 30 mV end; the discharge servo's
/// comparator window edge, INFERRED; 60 mF falls ~6 mV/s at 0.38 mA), or
/// after CAP_DIS_MAX_MS in all.
const CAP_STALL_MV: f32 = 150.0;
const CAP_STALL_DV_MV: f32 = 2.0;
const CAP_STALL_MS: u64 = 1000;
const CAP_DIS_MAX_MS: u64 = 300_000;
/// Mode 1's discharge current (uA) per DISREF 2..6, from the slope on ~1 mF
/// (device 138d145f, one unit, from 3.19 V: 0.38 / 0.72 / 0.88 / 0.95 /
/// ~1.05 mA; not in the order of the datasheet's AGNDP levels). DISREF 3
/// set to 0.685 mA (device 4c31e6da+, the owner's capacitor from 3.07 V:
/// the discharge's fit read 1028 .. 1048 uF at 0.72 for 982 from the
/// ramp; INFERRED, one unit, one capacitor).
const CAP_IDIS_REF: [f32; 5] = [380.0, 685.0, 880.0, 950.0, 1050.0];
/// The slope estimate: its first sample at or above CAP_DIS_ANCHOR_MV, and
/// at least CAP_DIS_SPAN_MV below it (device 138d145f: 912 uF for ~1 mF
/// from a few tens of mV after DC V).
const CAP_DIS_ANCHOR_MV: f32 = 200.0;
const CAP_DIS_SPAN_MV: f32 = 100.0;
/// After a charged capacitor's discharge the first final value waits for
/// two ramp results in a row within this fraction (device 138d145f, ~1 mF
/// from 3 V: finals 1191 / 942 / 1054 / 935 uF over 4 s; dielectric
/// absorption, INFERRED).
const CAP_CHG_AGREE: f32 = 0.03;
/// The discharge samples used for the slope: below the AD1 clamp (1.2 V at
/// the node) and above the end of the discharge.
const CAP_DIS_HI_MV: f32 = 1150.0;
/// The discharge's estimate counts for the range and the grey value from
/// this baseline on (device 1bc12c03, ~1 mF: 1131 / 1042 uF over the first
/// 0.1 / 0.2 s, then 987 .. 1019).
const CAP_DIS_BASE_MS: u64 = 200;
/// Before the first final value the ramp's grey value replaces the
/// discharge's only within this fraction of it (device 1bc12c03, ~1 mF
/// from 3 V: discharge 987 .. 1019 uF, then the ramp's first halves 1219 ..
/// 931 uF).
const CAP_DIS_AGREE: f32 = 0.1;
const CAP_DIS_LO_MV: f32 = 60.0;
/// The discharge's aux units (ui.rs draws them as a line, not a value).
pub const CAP_DIS_UNIT: &str = "Vdis";
pub const CAP_CHG_UNIT: &str = "Vchg";
/// Ramp ranges: polls of one ramp direction that make a result.
const CAP_LONG_N: usize = 16;
/// 6 / 60 mF: a ramp result this far (share) from the shown value starts
/// the range choice again from 600 uF (another capacitor on the leads).
const CAP_SWAP: f32 = 0.3;
/// r5 (600 uF) steps down to r4 below this share of its range.
const CAP_R5_DOWN: f32 = 0.07;
/// The oscillator ranges step down below this share of their range (to
/// the range whose 0.9 x full scale holds the value: then above 0.09, no
/// step back).
const CAP_OSC_DOWN: f32 = 0.08;
const FREQ_DEC: [f32; 7] = [0.01, 0.1, 1.0, 10.0, 100.0, 1000.0, 10000.0];
const ACV_WIN: [f32; 4] = [0.002, 0.01, 0.1, 1.0];
const ACMV_WIN: [f32; 2] = [0.01, 0.1];
const DCV_NEGK: [f32; 4] = [1.0, 1.00008, 1.00011, 1.0015];
const ACA_WIN: [f32; 6] = [0.001, 0.01, 0.01, 0.1, 0.1, 1.0];
const TC_K_MV: [f32; 16] = [
    -6.942, -4.8, -1.051, 3.044, 7.087, 11.157, 15.346, 19.592, 23.854, 28.077, 32.223, 36.274, 40.224,
    44.067, 47.786, 51.358,
];
const CFG_F13_R7: [u8; hy::CFG_LEN] = [
    0x52, 0xbb, 0x14, 0x83, 0x43, 0x40, 0x00, 0x5d, 0x31, 0x00, 0x00, 0x00, 0x88, 0x08, 0x00, 0x8e, 0x80, 0xc2, 0xcc,
    0xa8, 0x00, 0x54,
];
const CFG_F13_DISCHARGE: [u8; hy::CFG_LEN] = [
    0x52, 0xdd, 0x13, 0x83, 0x43, 0x40, 0x00, 0x5d, 0x31, 0x00, 0x00, 0x00, 0x88, 0x88, 0x00, 0x8e, 0x80, 0xc2, 0xcc,
    0xa8, 0x00, 0x54,
];

// ------------------------------------------------------- +1 digit, mohm
//
// AD1 (hy3131_v2_6.h): signed 24 bit, full scale 1.25 V / 0.9 = 1.3889 V at
// 8388607 codes (0.166 uV/code); ohm is ratiometric, code = R / Rref * 0.9 *
// 2^23. Every DC front end maps its 60000-count full scale to ~0.6 V at AD1, so
// the codes per displayed count are nearly the same everywhere:
//   function  range                        codes/count  per +1 digit  +1 digit
//   DC V      r0..r2  6 / 60 / 600 V           60.4         6.0         yes
//   DC V      r3      1000 V (10000 counts)    60.4         6.0         no (HV divider self-heating)
//   DC mV     r1      600 mV                   60.4         6.0         yes
//   DC mV     r0      60 mV (OP1 x10)          60.4         6.0         no (0.1 uV step: amp noise, EMF)
//   DC A      r0, r1  6 A / 10 A (10 mohm)     60.4         6.0         yes (owner 2026-11-21; 0.1 uV across the shunt: thermal EMF)
//   DC mA     r0, r1  60 / 600 mA (0.5 ohm)    30.2         3.0         yes (owner 2026-11-21; window 16)
//   DC uA     r0, r1  600 / 6000 uA (47.5 ohm) 28.7         2.9         yes (owner 2026-11-21; window 16)
//   ohm       r0      60 ohm (Rref 0.1k)       75.5 (1 mohm) 7.5        no (already mohm)
//   ohm       r1..r3  600 ohm .. 60 kohm       75.5         7.5         yes (r1: 600.000 ohm = mohm)
//   ohm       r4, r5  600 kohm, 6 Mohm         75.5         7.5         yes (owner 2026-11-14; hum / leakage: shield the leads)
//   ohm       r6      60 Mohm (Rref 63 M)     119.8        12.0         yes (owner 2026-11-14; hum / leakage)
//   continuity 75.5, diode 60.4, AC (AD2/RMS), cap, Hz, temp: no.
// A single conversion has only 6..7.5 codes per extra-digit step, so the
// extra digit comes from a moving average of the raw codes at the chopped
// R22 of MEDIUM / SLOW (0x16 / 0x17, the FR-05 table): the mean of N codes
// has 1/N code granularity (N = 8: 48 levels per step, N = 16: 120) and the
// noise drops by sqrt(N) (device ea73ea5, 6 V row: one 0x16 conversion 20 uV
// sd, 0x17 17 uV, still falling with averaging over 10..40 s). The window
// slides, so there is one reading per conversion (a window of 8 spans 1.6 s
// at 0x16, of 16 6.4 s at 0x17); it restarts on a step of more than ~2
// counts of the 60000-count format, on any OSR / range / mode change, and is
// not used in AC+DC.
// Ohm r0 is the stock 60 ohm row (f10 row 0: OPS1 = 1, the OP1 x10 gain also
// used by DC mV / A r0; the stock Rref constant 0.1 kohm = the 1 kohm r1
// reference / 10) that the stock never selects (its autorange clamps to r1..r6,
// dmm_v2_6.h section 2). Here it is in the autorange too (owner 2026-10-25,
// `ohm_auto_floor`: not with the "ON" variant) and a manual range, always with
// the default ohm variant (SFUVR = 2, the 0.90 mA one; the "ON" variant gives
// 0.28 mA on r1, OHM_ISC), with PA2 open (OHM_R0_ROW). Its gain is `ohm_row_gain`; the
// single offset 0x144 is the r1..r6 one: use REL.

// ------------------------------------------------- FR-05 conversion rate
//
// `Rate` sets how much converter time goes into one reading of the AD1 (DC)
// functions; the display smoothing on top of the readings is meter.rs
// (`Smooth`). Conversion periods: OSR * 30 / SYSCLK, x2 with the chopper
// (hy3131::ad1_period_us; device ea73ea5: 100.0 / 200.8 / 400.8 ms for
// 0x06 / 0x16 / 0x17, firmware/docs/device-check-2026-10-21.md "AD1 OSR
// characterization"). Each code's sinc^2 window is a whole number of 50 and
// 60 Hz periods (100 ms, 200 ms at 0x17), so every rate nulls both mains
// frequencies; the stock's moving-input OSR 8192 (0x15, a 50 ms window) did
// not null 50 Hz and is gone from the DC rows (dmm-rate-filter-survey.md
// sections 0, 8). DC V / mV / A run at the rate's R22 from the row on (`write_config`:
// written in the row, no R22 write after it, so R22_DROP does not apply).
//   rate    DC V / mV / A AD1 R22          ohm in range   code window (step reset ~2 counts)    readings
//   FAST    0x06 OSR 16384 unchopped,       0x16           none                                  10/s DC (2 dropped per offset
//           offset in firmware (fastvos.rs)                                                       refresh, every 30 s); ohm 5/s
//   MEDIUM  0x16 OSR 16384 chopped          0x17           V r0..r2 / mV r1 / A: 8 (1.6 s),      5/s DC, ohm 2.5/s
//   (dflt)                                                 mA / uA: 16 (3.2 s), ohm r0..r6:
//                                                          16 (6.4 s), others none
//   SLOW    0x17 OSR 32768 chopped          0x17           16 every range (6.4 s; ohm r0..r3:    2.5/s
//                                                          32, 12.8 s)
// Ohm keeps its own OSR steps (`poll_ohm`): 0x13 on OL, OSR_EARLY within
// R22_DROP_WIN_MS of the row write. Ohm MEDIUM / SLOW keep the stock's
// in-range 0x17 (emulator resautotest r30-300-30: at 0x16 the OL jump to
// 60 Mohm stepped down in 4 rows, not 3); FAST is 0x16 without the window
// (an unchopped ohm would need an offset per range of the autorange: not
// done). Before 2026-10-25 FAST was 0x15 and MEDIUM / SLOW ran the stock's
// 0x15 while moving / 0x17 once stable (10/s -> 2.5/s), which left 50 Hz
// unrejected exactly on inputs with AC content.
// The +1 digit (`Val::ext`, ext-capable ranges of the table above) is shown
// only while the window holds at least AVG_FULL conversions at the rate's
// R22: never in FAST (one unchopped conversion has ~1.6x the noise of one at
// 0x16, and its low-frequency noise does not average down), in MEDIUM /
// SLOW from the 8th conversion after a step / range change (1.6 s at MED,
// 3.2 s at SLOW; before opendm40 2026-10-13 the digit was drawn from the
// first conversion on).
// Applies to DC V, DC mV, DC A / mA / uA and ohm, not in AC+DC (the DC phase
// stays at the row's OSR 8192, ACDC_STOCK_OSR; its own phase logic). Not applicable (stock timing in every rate):
// AC (AD2 / RMS converter, its filter is the RMS EMA), capacitance and
// frequency (counter gates of 420 / 350 ms), temperature (thermocouple: three
// phases, ~2.2 s; resistive sensors: fixed OSR 32768 + EMA), continuity
// (instant beep, fast OSR) and diode (stock EMA).

/// Conversion rate of the AD1 functions (see the table above).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rate {
    Slow = 0,
    Medium = 1,
    Fast = 2,
}

/// SCPI / settings names, indexed by `Rate as usize`.
pub const RATE_NAMES: [&str; 3] = ["SLOW", "MED", "FAST"];

impl Rate {
    pub const ALL: [Rate; 3] = [Rate::Slow, Rate::Medium, Rate::Fast];

    pub fn from_u8(v: u8) -> Option<Rate> {
        Rate::ALL.get(v as usize).copied()
    }
}

/// R22 of SLOW (OSR 32768 chopped, 400 ms) and of MEDIUM (OSR 16384
/// chopped, 200 ms) in DC V / mV / A (FAST: fastvos::R22_FAST); ohm's
/// in-range OSR at MEDIUM and SLOW / at FAST (`steady_osr`).
const OSR_SLOW: u8 = 0x17;
const R22_MED: u8 = 0x16;
/// DMM rail (PE2) up -> the row is written this much later (`set_suspended`).
/// The stock waits 10 ms after raising PE2 before it drops PC4 and sets the
/// DMM up (FUN_0800b384); a wake that left PC4 on wrote the row at once,
/// into a chip still powering up (device check 2026-10-21, Bluetooth 1g).
pub const RAIL_SETTLE_MS: u64 = 50;
/// Stall watchdog (`Dmm::watchdog`): row read-back period with no reading,
/// and the shortest silence that restarts the row anyway.
const WD_CHECK_MS: u64 = 2_000;
const WD_IDLE_MS: u64 = 10_000;
/// Row index of R2A (the first of the 8 read-back bytes R2A..R31).
const CHK_AT: usize = 10;
/// Ohm's in-range OSR within R22_DROP_WIN_MS of the row write (R22_LATE:
/// OSR 8192 chopped, 100 ms), the row's own R22.
const OSR_EARLY: u8 = 0x15;

/// UF-21: text for the UI when the mV-first AUTO is selected for V
/// (`Dmm::mv_auto_warn`).
pub const MV_AUTO_WARN: &str = "AUTO starts on mV: AUTO+ is safer";

/// Code window of an AD1 range (FR-05 table): (window, restart threshold in
/// codes, extra digit possible); None = no averaging (avg_n 0). Thresholds
/// ~2 counts of the 60000-count format: V / mV / A 60.4 codes per count,
/// mA 30.2, uA 28.7, ohm 75.5, ohm r6 119.8 (see the +1 digit table).
fn avg_cfg(rate: Rate, acdc: bool, mode: u8, range: i8) -> Option<(usize, i32, bool)> {
    if acdc || rate == Rate::Fast {
        return None;
    }
    let (medium, thr, ext) = match (mode, range) {
        (1, 0..=2) | (3, 1) | (7, _) => (8, 120, true),
        (1 | 3, _) => (1, 120, false),
        // mA / uA: half the codes per count of V, so twice the window.
        (8, _) => (16, 60, true),
        (9, _) => (16, 57, true),
        (10, 0) => (16, 150, false),
        (10, 1..=5) => (16, 150, true),
        (10, 6) => (16, 240, true),
        (10, OHM600 | OHMNS) => return None,
        (10, _) => (1, 150, false),
        _ => return None,
    };
    let n = match rate {
        Rate::Slow if mode == 10 && range <= 3 => 32,
        Rate::Slow => 16,
        _ => medium,
    };
    (n > 1).then_some((n, thr, ext))
}

/// What `rate` gives in function `mode` / `range`: (code window in
/// conversions, 1 = none; the +1 digit is shown). See the FR-05 and +1
/// digit tables: FAST never averages; MEDIUM / SLOW average 8..32 steady
/// conversions (`rate_period` each) where the table says so.
pub fn rate_window(rate: Rate, acdc: bool, mode: u8, range: i8) -> (usize, bool) {
    avg_cfg(rate, acdc, mode, range).map_or((1, false), |(n, _, ext)| (n, ext))
}

/// The extra digit can appear in HY3131 `mode` / `range` at `rate`: the
/// averaged ranges of the +1 digit table (`avg_cfg`; never in FAST nor in
/// AC+DC), the experimental 600 Mohm (`Ohm600::ext`) and the frequency
/// counter (`freq_ext`: at the low end of every range). The DMM page keeps
/// the extra-digit layout while this holds (ui::DmmView::ext_slot), so the
/// digit appearing or going does not move the others.
pub fn ext_possible(rate: Rate, acdc: bool, mode: u8, range: i8) -> bool {
    !acdc && (mode == 14 || is_ohm600(mode, range) || rate_window(rate, acdc, mode, range).1)
}

/// AD1 conversion period of `rate` in function `mode`, ms: one reading per
/// conversion (FR-05 table: DC V / mV / A FAST 100, MED 200, SLOW 400; ohm
/// FAST 200, MED and SLOW 400).
pub fn rate_period(rate: Rate, mode: u8) -> u32 {
    let dc = matches!(mode, 1 | 3 | 7..=9);
    match rate {
        Rate::Fast if dc => 100,
        Rate::Fast => 200,
        Rate::Medium if dc => 200,
        _ => 400,
    }
}

/// The extra digit is real: an ext-capable range with at least AVG_FULL
/// slow conversions in the window (FAST never averages, see `avg_cfg`).
fn ext_ok(ext: bool, n: u8) -> bool {
    ext && n >= AVG_FULL
}

/// Moving average of raw AD1 codes (|AD1| in ohm).
struct Avg {
    buf: [i32; AVG_MAX],
    n: usize,
    i: usize,
    sum: i32,
    len: usize,
}

const AVG_MAX: usize = 32;
/// Readings with at least this many slow conversions averaged have the full
/// +1 digit resolution (`Val::ext`). SCPI MEAS? after a function change
/// prefers such a reading but waits for it only SCPI_SETTLE_MS (main.rs),
/// which a full window never meets (~5.3 s after the switch, R22_LATE).
pub const AVG_FULL: u8 = 8;

impl Avg {
    const fn new() -> Self {
        Avg { buf: [0; AVG_MAX], n: 0, i: 0, sum: 0, len: 0 }
    }

    fn reset(&mut self) {
        self.n = 0;
        self.i = 0;
        self.sum = 0;
    }

    /// Add `x` to a window of `len` codes, restarting when `x` is more than
    /// `thr` codes from the mean or the window length changed. Returns the
    /// mean (sum <= 32 * 2^23 fits i32; the fraction is added separately to
    /// keep it exact in f32).
    #[inline(never)]
    fn push(&mut self, x: i32, len: usize, thr: i32) -> f32 {
        let len = len.clamp(1, AVG_MAX);
        if len != self.len || (self.n > 0 && (x - self.sum / self.n as i32).abs() > thr) {
            self.reset();
            self.len = len;
        }
        if self.n == len {
            self.sum -= self.buf[self.i];
        } else {
            self.n += 1;
        }
        self.buf[self.i] = x;
        self.sum += x;
        self.i = (self.i + 1) % len;
        let n = self.n as i32;
        (self.sum / n) as f32 + (self.sum % n) as f32 / n as f32
    }
}

// ------------------------------------------------------------ temperature
//
// Sensors of the temperature function (mode 15). 0 = the stock type-K
// thermocouple path (cfg f15, three phases, cold junction = the HY3131 internal
// sensor). 1..6 are 2-wire resistive sensors read through the ohm path (cfg
// f10_p8clr, the stock default ohm variant m+8 == 0, ratiometric:
// R = |AD1| * Rref[r] / 0.9 / 2^23, gain cal 0x124 + 4r, offset cal 0x144):
//   PT100  fixed r1 (600 ohm, Rref 1 k), PT1000 fixed r2 (6 k, Rref 10 k):
//     Callendar-Van Dusen (IEC 60751), -200..850 C.
//   NTC (Beta model, 1/T = 1/T25 + ln(R/R25)/B), -55..300 C: r2..r6 with
//     hysteresis, starting at the lowest range that holds R25.
// Excitation: the measured short-circuit current of the range (OHM_ISC,
// default variant) scaled as if the drop across Rref stayed at its
// short-circuit value: I = Isc * Rref / (Rref + R), P = I^2 R; see
// `t_excitation`. *Inferred*: the source is not that simple (open-circuit
// 2.17 V, short-circuit drop 0.90 V on r1, where OP3 limits the current).
// Lead resistance is not modelled separately: a 2-wire lead pair adds
// 0.39 C per 0.1 ohm on a PT100 (0.039 C on a PT1000, negligible for NTCs);
// trim it with the per-sensor offset (or REL).

// ---------------------------------------------------- temperature correction
//
// Owner 2026-11-28 (as for the DP100): the readings of DC mV / V and ohm
// corrected by the HY3131 internal sensor, with coefficients the owner
// measures per range (fridge / warm-up against a stable source; DC 6 V:
// -45 ppm / C) and sets over SCPI (TCORrection, scpi.rs); Settings >
// Multimeter "Temp correction" turns it on. The sensor is the cold
// junction's (poll_temp): read inside these functions (always, the
// status bar shows it: owner 2026-11-28) by pointing AD1's
// input (R33) at it for two conversions and back (`ts_step`, every
// TS_EVERY_MS: ~2.5 s without a reading, the shown one stays), with the
// thermocouple row's AGND (R31 SAGND) so the thermocouple formula's scale
// holds; the AD1 gain (R25 AD1IG) and reference (R28) of the DC V and ohm
// rows are the thermocouple row's.
// reading x (1 - ppm 1e-6 (T - T0)).

/// Coefficient slots: 0..1 DC mV 60 / 600 mV, 2..5 DC V 6 / 60 / 600 /
/// 1000 V, 6..12 ohm 60 ohm .. 60 Mohm, 13 the 600 Mohm range.
pub const TC_N: usize = 18;
/// The shunt's 4 slots (`sh_apply`, SCPI TCORrection:SHUNt <i>).
pub const TC_SH: usize = 14;
/// 1 / 7.5^5: the slow state's drive (I / 7.5 A)^5.
const SH_SLOW: f32 = 1.0 / 23730.469;
/// The sensor read's interval (owner: once a minute).
const TS_EVERY_MS: u64 = 60_000;
/// The sensor read's AD1 setup, the thermocouple row's (CFG_F15): R22 rate
/// (OSR 16384, chopped, 200 ms a result), R23 AD1 enable / buffers, R28
/// reference PB6 - AGND, R31 AGND and the reference voltage, R33 the
/// sensor (SAD1I 11; 10 for the second phase). The DC V rows differ in
/// R22 / R31, the ohm rows also in R23 / R28 (a ratiometric reference)
/// and R31's low bits (owner 2026-11-29: -90 .. -100 C in ohm).
const TS_REGS: [(u8, u8); 5] = [(0x22, 0x16), (0x23, 0x83), (0x28, 0x31), (0x31, 0xD7), (0x33, 0xAF)];
/// The correction uses a sensor value at most this old.
const TS_MAX_AGE_MS: u64 = 5 * 60_000;
/// With the external NTC (power.rs `ntc_read`, owner 2026-12-12): the
/// correction and the status bar use the NTC only (read every 2 s, fresh
/// for NTC_MAX_AGE_MS), the HY3131 sensor is not read (no gaps in the
/// readings; owner: its values are poor).
const NTC_MAX_AGE_MS: u64 = 10_000;

/// The coefficient slot of HY3131 `mode` / `range` (DC mV 3, DC V 1, ohm
/// 10; not nS).
pub fn tc_idx(mode: u8, range: i8) -> Option<usize> {
    let r = range.max(0) as usize;
    match mode {
        3 => Some(r.min(1)),
        1 => Some(2 + r.min(3)),
        10 if range <= OHM600 => Some(6 + r),
        _ => None,
    }
}

/// `x` rounded half away from zero (no f32::round in no_std).
#[inline(never)] // size
fn rnd16(x: f32) -> i16 {
    (if x < 0.0 { x - 0.5 } else { x + 0.5 }) as i16
}

/// The correction's factor: 1 - ppm x 10 `k` 1e-7 (T - T0).
fn tc_factor(k: i16, t: f32, t0: f32) -> f32 {
    1.0 - k as f32 * 1e-7 * (t - t0)
}

/// The record words (10): slots two a word, slots 14..17 (the shunt's) in
/// words 8 / 9; word 7: T0 (C x 100 from 25) | on << 16 | the status bar
/// temperature OFF << 17 (0: on, the default).
fn tc_pack(c: &[i16; TC_N], t0: i16, on: bool, bar: bool) -> [u32; 10] {
    let mut w = [0u32; 10];
    for (i, k) in c.iter().enumerate() {
        w[i / 2 + i / TC_SH] |= (*k as u16 as u32) << (16 * (i % 2));
    }
    w[7] = t0 as u16 as u32 | (on as u32) << 16 | (!bar as u32) << 17;
    w
}

fn tc_unpack(w: &[u32]) -> ([i16; TC_N], i16, bool, bool) {
    let mut c = [0i16; TC_N];
    for (i, k) in c.iter_mut().enumerate() {
        *k = (w[i / 2 + i / TC_SH] >> (16 * (i % 2))) as u16 as i16;
    }
    (c, w[7] as u16 as i16, w[7] >> 16 & 1 != 0, w[7] >> 17 & 1 == 0)
}

/// The shunt self-heating model's state step (owner 2026-11-29, `sh_apply`):
/// `x` follows drive `u` with time constant `tau` (s) over `dt` (s), e^-dt/tau
/// as 1 / (1 + q + q^2 / 2) (no exp in no_std; within 1 % of it to q = 1).
#[inline(never)] // size
fn sh_step(x: f32, u: f32, dt: f32, tau: f32) -> f32 {
    let q = dt / tau.fmax(1.0);
    u + (x - u) / (1.0 + q + q * q * 0.5)
}

/// The shunt correction's ppm (negative: the reading low, device
/// 2026-11-29): fast state (A^2) x Kf ppm / A^2, slow ((I / 7.5 A)^5) x
/// Ks ppm (its steady value at 7.5 A).
fn sh_ppm(k: &[f32; 4], x: &[f32; 2]) -> f32 {
    -(k[0] * x[0] + k[2] * x[1])
}

/// The largest ohm null (ohm): a lead pair, not a resistor (Resistor
/// Settings "Null" takes the reading only up to this).
pub const OHM_NULL_MAX: f32 = 10.0;

/// Short sensor names (SCPI CONF:TEMP <name>, SENS:TEMP:TRAN?).
pub const T_NAMES: [&str; 7] = ["TCK", "PT100", "PT1000", "NTC10K3950", "NTC10K3435", "NTC100K3950", "NTCUSER"];
// Test sources shown on the DMM page (`test_current`).
/// Ohm r0 (60 ohm) row: the stock f10 row 0 with PA2's DS2 / FS2 open (R2B
/// 0x46 -> 0x40), i.e. the r1 row with OPS1 = 1 (OP1 x10). Device 2026-10-26
/// (MR9270 on V-COM, 10 / 20 / 50 ohm, manual 60 / 600 ohm, alternating): with
/// PA2 closed r0 read 0.971 x r1 (Rref 0.1 k, r1's gain), with it open 1.009.
/// What PA2 is wired to on the board is not known.
const OHM_R0_ROW: [u8; hy::CFG_LEN] = {
    let mut c = CFG_F10_P8CLR[0];
    c[0x0B] &= !0x06;
    c
};

// Ohm r7: the experimental 600 Mohm range (firmware/docs/ohm-600m.md). Manual
// only: the autorange, the AUTO key's short-press range steps and a restored
// setting never reach it (`set_range` item 7, SCPI RES:RANG above 60 Mohm).
// The 6 Mohm row (Rref 10 Mohm) with OP3 on AGNDP9 (~1.05 V, the level the
// V/ohm node leaks to: the leak is then a constant share of the current) and
// AD1 absolute against PB6 - AGND, 200 ms. Two phases on AD1 = OP1O - PB3:
// OP1 on PB0 (the jack, Vx) and OP1 on FB (OP3's side of Rref, Vfb); the
// same OP1 and AD1 path, so their offsets cancel in Vfb - Vx (device
// 2026-10-28: FB via OP1 vs FB on AD1 directly 5.7 uV apart).
// R = Rref * Vx / (Vfb - Vx); a ratio of two conversions on one reference.
pub const OHM600: i8 = 7;
/// Ohm r8: conductance, 60.00 nS (owner 2026-11-21). The 600 Mohm hardware
/// and phases (`is_ohm600` holds for it too), the result as G = I / Vx:
/// (Vfb - Vx) / (Rref Vx), less the learned leak. It goes to 0 as R goes
/// up (no division by a vanishing drop), and a parallel leak only adds to
/// it, so REL on open leads takes the jacks' own leakage off. Manual only,
/// as 600 Mohm.
pub const OHMNS: i8 = 8;
/// Whether HY3131 `mode` / `range` runs the 600 Mohm hardware (600 Mohm or
/// nS).
pub fn is_ohm600(mode: u8, range: i8) -> bool {
    mode == 10 && (range == OHM600 || range == OHMNS)
}
/// Whether HY3131 `mode` / `range` is the nS range.
pub fn is_ns(mode: u8, range: i8) -> bool {
    mode == 10 && range == OHMNS
}
/// nS full scale, and the floor of the step that restarts its average (nS;
/// `Ohm600::average`: 2 % of the mean, at least 2 % of this).
const NS_FS: f32 = 60.0;
const NS_STEP_FLOOR: f32 = 5.0;
/// The ohm autorange's top: 60 Mohm (r7 is manual only).
const OHM_AUTO_TOP: i8 = 6;
/// Open leads (`Ohm600::learn`): the drop across Rref below this (an Rx
/// above ~7 Gohm) with the jack within 10 % of FB.
const OHM600_OPEN_DROP: f32 = 1.5e-3;
/// From a row write to its first reading (2 x (skip + keep) results of
/// 200 ms and the settle), for a host's READ? / MEAS? wait (`deadline`).
const OHM600_FIRST_MS: u64 = 2_500;
const OHM600_ROW: [u8; hy::CFG_LEN] = {
    let mut c = CFG_F10_P8CLR[5];
    c[0x02] = 0x16; // R22: OSR 16384, 200 ms (10 mains periods)
    c[0x08] = 0x31; // R28: AD1 reference PB6 - AGND
    c[0x11] = (c[0x11] & 0xF0) | 3; // R31 SFUVR: AGNDP9
    c
};
/// R32 of the two phases: OP1+ on PB0 (the row's own), on FB.
const OHM600_R32: [u8; 2] = [0x3C, 0x39];
/// Rref of r5 / r7, kohm (nominal; `Ohm600::gain` trims it).
const OHM600_RREF: f32 = 10_000.0;
/// Full scale, kohm.
const OHM600_FS: f32 = 600_000.0;
/// AD1 volts per code (IG 0.9 of the r5 row, REFO 1.25 V).
const OHM600_V: f32 = 1.25 / 0.9 / AD1_DIV;
/// Readings averaged (a sliding mean; it restarts on a step over
/// OHM600_STEP or an OL).
const OHM600_AVG: usize = 4;
const OHM600_STEP: f32 = 0.02;
/// One range over three decades: the digits of the 6000-count range of the
/// value's decade (5.570 / 55.70 / 557.0 Mohm; a decade change needs 3 %
/// past the 6 / 60 Mohm boundary), plus the small extra digit where the
/// mean's own spread allows it (`Ohm600::ext`).
const OHM600_DEC_HYST: f32 = 0.03;
/// Short-circuit current (A) of the r7 source: AGNDP9 through 10 Mohm, jacks
/// shorted (docs/data/short.csv AGNDP9,R10M).
pub const OHM600_ISC: f32 = 1.047e-7;

/// The 600 Mohm phase cycle and its RAM-only tuning (SCPI DBG:OHM6).
#[derive(Clone, Copy)]
pub struct Ohm600 {
    /// Gain on the nominal Rref.
    pub gain: f32,
    /// Subtracted from Vfb - Vx, V.
    pub off: f32,
    /// The V/ohm node's leak as a conductance across the jacks, S, learned
    /// on open leads (`learn`; RAM only, 0 until then). Device 2026-10-28:
    /// 48.5 pA at 1.047 V, ~21.6 Gohm.
    pub leak: f32,
    leak_n: u8,
    /// Open pairs in a row (`learn` skips the first: the node still
    /// settling after the leads came off).
    open_run: u8,
    /// Learning on (DBG:OHM6 with a leak value freezes it, a negative one
    /// turns it back on).
    learn_on: bool,
    /// The decimals were chosen since the row write (`decimals`).
    dec_set: bool,
    /// The extra digit shown (`ext`, with hysteresis).
    ext_on: bool,
    /// Conversions dropped after a phase switch / kept (their median).
    pub skip: u8,
    pub keep: u8,
    ph: u8,
    n: u8,
    buf: [i32; 8],
    a: i32,
    /// The last phase medians (codes), for DBG:OHM6?.
    pub last: (i32, i32),
    hist: [f32; OHM600_AVG],
    hn: u8,
    /// Decimals shown (Mohm), `decimals`.
    dec: u8,
}

impl Ohm600 {
    pub const NEW: Ohm600 = Ohm600 { gain: 1.0, off: 0.0, skip: 2, keep: 3, ph: 0, n: 0, buf: [0; 8], a: 0, last: (0, 0), hist: [0.0; OHM600_AVG], hn: 0, dec: 1, leak: 0.0, leak_n: 0, open_run: 0, learn_on: true, dec_set: false, ext_on: false };

    /// A row write: phase A (the row's R32), no samples, no average.
    fn restart(&mut self) {
        self.ph = 0;
        self.n = 0;
        self.hn = 0;
        self.open_run = 0;
        self.dec_set = false;
        self.ext_on = false;
    }

    /// One AD1 result. Some(R32 to write) when the phase ends; `done` then
    /// holds (Vx, Vfb) codes when both phases are in.
    fn step(&mut self, code: i32, done: &mut Option<(i32, i32)>) -> Option<u8> {
        let keep = self.keep.clamp(1, 8);
        if self.n < self.skip {
            self.n += 1;
            return None;
        }
        self.buf[(self.n - self.skip) as usize] = code;
        self.n += 1;
        if self.n < self.skip + keep {
            return None;
        }
        let m = median_i32(&mut self.buf[..keep as usize]);
        self.n = 0;
        if self.ph == 0 {
            self.a = m;
        } else {
            self.last = (self.a, m);
            *done = Some(self.last);
        }
        self.ph ^= 1;
        Some(OHM600_R32[self.ph as usize])
    }

    /// nS from the phase codes (may be a little below 0: noise, the leak's
    /// estimate), None = OL (above `fs`, or the jack at COM: a short).
    fn ns(&self, a: i32, b: i32, fs: f32) -> Option<f32> {
        let vx = a as f32 * OHM600_V;
        let drop = (b - a) as f32 * OHM600_V - self.off;
        let g = drop / (OHM600_RREF * 1e3 * self.gain * vx) * 1e9 - self.leak * 1e9;
        (vx > 0.01 && g <= fs).then_some(g)
    }

    /// kohm from the phase codes, None = OL (no drop across Rref, or above
    /// the range).
    fn kohm(&self, a: i32, b: i32, ov: f32) -> Option<f32> {
        let vx = a as f32 * OHM600_V;
        // The current through Rref less the leak's share at this Vx.
        let drop = (b - a) as f32 * OHM600_V - self.off - self.leak * vx * OHM600_RREF * 1e3 * self.gain;
        let k = OHM600_RREF * self.gain * vx / drop;
        (drop > 0.0 && k >= 0.0 && k <= ov * OHM600_FS).then_some(k)
    }

    /// Open leads (the drop under OHM600_OPEN_DROP, the jack near FB): all
    /// the current through Rref is the node's leak; its conductance (as a
    /// resistor across the jacks, the simplest model; whether it is one is
    /// *unknown*) into a mean over the last ~4.
    #[inline(never)] // .cold (link-native.x): 600 Mohm / nS only
    fn learn(&mut self, a: i32, b: i32) {
        let (vx, vf) = (a as f32 * OHM600_V, b as f32 * OHM600_V);
        let drop = vf - vx - self.off;
        // Not open: a drop too large, or none / negative (the jack driven
        // at or above FB: a charged capacitor, a source).
        if !self.learn_on || drop >= OHM600_OPEN_DROP || drop <= 0.0 || vx < 0.9 * vf {
            self.open_run = 0;
            return;
        }
        self.open_run = self.open_run.saturating_add(1);
        if self.open_run < 2 {
            return;
        }
        let g = drop / (OHM600_RREF * 1e3 * self.gain) / vx;
        self.leak = if self.leak_n == 0 { g } else { self.leak + (g - self.leak) * 0.25 };
        self.leak_n = self.leak_n.saturating_add(1);
    }

    /// The sliding mean with `k` added (restarted on a step of more than
    /// OHM600_STEP of the mean, at least of `floor`).
    #[inline(never)] // .cold (link-native.x): 600 Mohm / nS only
    fn average(&mut self, k: f32, floor: f32) -> f32 {
        let n = self.hn as usize;
        if n > 0 {
            let mean = self.hist[..n].iter().sum::<f32>() / n as f32;
            if (k - mean).abs() > OHM600_STEP * mean.abs().fmax(floor) {
                self.hn = 0;
            }
        }
        let n = self.hn as usize;
        if n == OHM600_AVG {
            self.hist.copy_within(1.., 0);
            self.hist[n - 1] = k;
        } else {
            self.hist[n] = k;
            self.hn += 1;
        }
        let n = self.hn as usize;
        self.hist[..n].iter().sum::<f32>() / n as f32
    }
}

impl Ohm600 {
    /// Decimals for `mohm` (the decade's 6000-count format, with
    /// hysteresis around 6 / 60 Mohm).
    #[inline(never)] // .cold (link-native.x): 600 Mohm / nS only
    fn decimals(&mut self, mohm: f32) -> u8 {
        let want = if mohm < 6.0 { 3 } else if mohm < 60.0 { 2 } else { 1 };
        if !self.dec_set {
            // The first reading after the row write takes its decade.
            self.dec = want;
            self.dec_set = true;
        } else if want != self.dec {
            // The boundary between the shown and the wanted decade.
            let b = if want.max(self.dec) == 3 { 6.0 } else { 60.0 };
            if (mohm - b).abs() > OHM600_DEC_HYST * b {
                self.dec = want;
            }
        }
        self.dec
    }

    /// The extra digit: a full window whose mean's spread (sd / sqrt n of
    /// the readings in it, kohm) is about one such digit or less (as the
    /// other ranges' extra digits: DC V 6 V shows its 10 uV at a ~7 uV mean
    /// sd); on at 0.7 digit, off above 1.3 (no flicker at the edge).
    // (Plain loops, no iterator chains or table: smaller, for region B.)
    fn ext(&mut self, dec: u8) -> bool {
        let n = self.hn as usize;
        if n < OHM600_AVG {
            self.ext_on = false;
            return false;
        }
        let h = &self.hist[..n];
        let mut m = 0.0;
        for &x in h {
            m += x;
        }
        m /= n as f32;
        let mut var = 0.0;
        for &x in h {
            var += (x - m) * (x - m);
        }
        var /= (n - 1) as f32;
        // kohm of one extra digit: 1000 / 10^(dec + 1).
        let mut digit = 100.0;
        for _ in 0..dec.min(3) {
            digit *= 0.1;
        }
        let k = if self.ext_on { 1.3 } else { 0.7 };
        self.ext_on = var / n as f32 <= k * k * digit * digit;
        self.ext_on
    }
}

fn median_i32(v: &mut [i32]) -> i32 {
    v.sort_unstable();
    v[v.len() / 2]
}

/// Calibration gain of ohm row `r` from its own slot `cal_r` (0x124 + 4r).
/// r0: the slot is not a calibration (the stock never selects r0,
/// dmm_v2_6.h section 2; 1.005 on the dumped unit, a round value like the
/// other unused slots, inferred), so r1's gain `cal_r1` (the shared 1 kohm
/// reference, PA4 DF) x the record's DC mV x10 / x1 gain ratio `mv10 / mv1`
/// (0x24 / 0x28, the same OP1 x10 stage; 0.9895 on the dumped unit, the x10
/// path reads ~1 % high). That leaves r0 / r1 = 0.9991 at 50 ohm (device
/// 2026-10-26).
fn ohm_row_gain(r: usize, cal_r: f32, cal_r1: f32, mv10: f32, mv1: f32) -> f32 {
    if r == 0 { cal_r1 * mv10 / mv1 } else { cal_r }
}

/// Ohm short-circuit test current (A) per range, [default variant, "ON"
/// variant (m+8, p8set rows)]: the drop across Rref / Rref with V/ohm - COM
/// shorted, measured on one unit with DBG:SRC (tools/srcmap.py; data:
/// docs/data/short.csv, the stock row's own tap: VDS15 default, AGNDP7 ON,
/// AGNDP8 ON on r5). r0 (60 ohm, always the default variant,
/// `Dmm::write_config`) = r1's default value, inferred: its own row has the
/// same tap and Rref switches but was not measured. r6 (60 M, the
/// current-source row): not measured, None.
/// No higher current (owner, external ammeter, 600 ohm, 2026-11-21): the
/// tap sets it up to VDS15, AGNDP7 0.28 / AGNDP9 (1.05 V) 0.42 / VDS15
/// (2.05 V) 0.86 mA, but VDS16 (2.33 V) gives 0.86 mA too (the default rows
/// with VDS16, and DBG:SRC VDS16,R1K, whose own estimate said 1.24 mA).
pub const OHM_ISC: [[Option<f32>; 2]; 7] = [
    [Some(8.983e-4), Some(8.983e-4)],
    [Some(8.983e-4), Some(2.795e-4)],
    [Some(1.969e-4), Some(5.842e-5)],
    [Some(2.026e-5), Some(6.559e-6)],
    [Some(2.172e-6), Some(6.640e-7)],
    [Some(2.153e-7), Some(8.557e-8)],
    [None, None],
];
/// Diode test current (A): OP3 as a current source (SMODE 0110, SCP / SCN)
/// through RLD, not an Rref; 0.756 mA measured on one unit (VDS15 tap, the
/// MR9270S+ mA input into the jacks; device-check "RLD current-source path").
pub const DIODE_I: f32 = 0.756e-3;
/// Continuity test current (A), signed against diode's: -0.260 mA measured
/// on one unit (MR9271S mA input into V/ohm - COM, 2026-10-30; diode read
/// +0.753 mA, ohm 600 +0.868 mA the same way): its source drives the other
/// way.
pub const CONT_I: f32 = -0.260e-3;

/// Ohm test current (A) of range `r` and variant `var` (Dmm::ohm_var):
/// OHM_ISC, the most the range drives through the probes (with R between
/// them it is less). None where it is not measured (r6).
pub fn ohm_test_current(r: i8, var: u8) -> Option<f32> {
    if r == OHM600 || r == OHMNS {
        return Some(OHM600_ISC);
    }
    OHM_ISC[r.clamp(0, 6) as usize][(var & 1) as usize]
}

/// Test current (A) the DMM page shows for `mode` (10 ohm: per range and
/// variant, `ohm_test_current`; 11 continuity: CONT_I; 12 diode: DIODE_I),
/// None elsewhere.
pub fn test_current(mode: u8, r: i8, var: u8) -> Option<f32> {
    match mode {
        10 => ohm_test_current(r, var),
        11 => Some(CONT_I),
        12 => Some(DIODE_I),
        _ => None,
    }
}

/// Natural log (no libm): exponent * ln2 + atanh series of the mantissa.
fn ln(x: f32) -> f32 {
    let b = x.to_bits();
    let mut e = ((b >> 23) & 0xFF) as i32 - 127;
    let mut m = f32::from_bits((b & 0x007F_FFFF) | 0x3F80_0000);
    if m > 1.414_213_6 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    e as f32 * core::f32::consts::LN_2 + 2.0 * s * (1.0 + s2 * (1.0 / 3.0 + s2 * (0.2 + s2 * (1.0 / 7.0))))
}

/// Platinum RTD, IEC 60751 Callendar-Van Dusen: R/R0 -> C (None outside
/// -200..850 C). T >= 0 closed form (written without the cancellation of the
/// textbook quadratic), T < 0 Newton on the full equation.
fn pt_temp(x: f32) -> Option<f32> {
    const A: f32 = 3.9083e-3;
    const B: f32 = -5.775e-7;
    const C: f32 = -4.183e-12;
    if !(0.18..=3.95).contains(&x) {
        return None;
    }
    let mut t = 2.0 * (x - 1.0) / (A + sqrt(A * A + 4.0 * B * (x - 1.0)));
    if x < 1.0 {
        for _ in 0..4 {
            let f = 1.0 + t * (A + t * B) + C * (t - 100.0) * t * t * t - x;
            let d = A + 2.0 * B * t + C * t * t * (4.0 * t - 300.0);
            t -= f / d;
        }
    }
    if (-200.0..=850.0).contains(&t) { Some(t) } else { None }
}

/// NTC, Beta model: R (ohm) -> C (None outside -55..300 C).
fn ntc_temp(r: f32, r25: f32, beta: f32) -> Option<f32> {
    if r <= 0.0 {
        return None;
    }
    let t = 1.0 / (1.0 / 298.15 + ln(r / r25) / beta) - 273.15;
    if (-55.0..=300.0).contains(&t) { Some(t) } else { None }
}

/// The bottom buttons: the stock six and the power meter (owner
/// 2026-10-22: a full function, the 7th button).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Volt,
    Amp,
    Ohm,
    Cap,
    ContDiode,
    HzTemp,
    Power,
}

impl Button {
    pub const ALL: [Button; 7] = [Button::Volt, Button::Amp, Button::Ohm, Button::Cap, Button::ContDiode, Button::HzTemp, Button::Power];
}

/// A formatted readout: value in display units, digits, unit text, OL.
#[derive(Clone, Copy)]
pub struct Val {
    pub v: f32,
    /// Decimals of the 60000-count format (history, chart, BT, aux use this).
    pub dec: u8,
    pub unit: &'static str,
    pub ol: bool,
    /// `v` resolves one more digit (averaged reading, see `avg_cfg`): the
    /// main readout shows `dec + 1` decimals, the last one in a small font.
    pub ext: bool,
}

impl Val {
    #[inline(never)] // size
    const fn new(v: f32, dec: u8, unit: &'static str) -> Self {
        Val { v, dec, unit, ol: false, ext: false }
    }
    #[inline(never)] // size
    const fn ol(dec: u8, unit: &'static str) -> Self {
        Val { v: 0.0, dec, unit, ol: true, ext: false }
    }
    /// The readout with the extra digit (not for OL).
    const fn with_ext(self, ext: bool) -> Self {
        Val { ext: ext && !self.ol, ..self }
    }
}

#[derive(Clone, Copy)]
pub struct Reading {
    pub mode: u8,
    pub range: i8,
    pub main: Val,
    pub aux1: Option<Val>,
    pub aux2: Option<Val>,
    /// Main value in base SI units (V, A, ohm, F, Hz, C) for SCPI / BT.
    pub si: f32,
    pub auto: bool,
    /// Range label in auto: "AUTO+" instead of "AUTO".
    pub auto_plus: bool,
    /// AC+DC sub-mode: main = sqrt(AC^2 + DC^2), aux1 = AC part, aux2 = DC
    /// part; `mode` is then always the DC mode (1, 3, 7..9).
    pub acdc: bool,
    /// AUTO coupling (sub-mode 3, `Dmm::cpl_auto`): main = the part AUTO
    /// picked (the DC part, signed, or the AC part's RMS), `mode` = the DC
    /// or the AC mode of that part (so `meter::func_of`, the limits slot,
    /// smoothing and the glyph above the unit follow it), aux1 / aux2 = the
    /// AC / DC parts as in AC+DC; `acdc` is false.
    pub cpl_auto: bool,
    pub seq: u32,
    /// Conversions in the moving average behind `main` / `si` (0 = not an
    /// averaged range); `AVG_FULL` or more = full +1-digit resolution.
    pub avg_n: u8,
    /// Wrong-connection alert in force (sentinel.rs).
    pub alert: Alert,
    /// Power meter (`pw`): all its values; main = P (fallback: S), aux1 =
    /// V, aux2 = I, `mode` = the AC A mode of the current range.
    pub power: Option<pw::PowerVals>,
    /// Provisional (../docs/history/switch-latency.md proposals 1 / 6): a value a gate
    /// still holds (the first DC conversions after a range / function
    /// change, AC+DC before both parts, the AC part settling, the AUTO
    /// coupling's first decision), or the new function's placeholder (`main`
    /// NaN: dashes). Drawn dimmed on the DMM page only; never fed to the
    /// meter (statistics, REL, limits, trend, CSV, beeps), autorange, the
    /// sentinel, BT or SCPI (`Dmm::poll` returns it without clearing
    /// `reading_pending` or counting `seq`).
    pub prov: bool,
}

impl Reading {
    /// The burden voltage readout (`Dmm::burden_val`) in this reading: its
    /// aux slot (0 / 1) and value. Recognised by its unit: no other aux
    /// value of a plain A function is in V (aux1 Hz, aux2 % duty / loop).
    pub fn burden(&self) -> Option<(usize, Val)> {
        if !matches!(self.mode, 4..=9) || self.parts() || self.power.is_some() {
            return None;
        }
        for (i, v) in [self.aux1, self.aux2].into_iter().enumerate() {
            if let Some(v) = v.filter(|v| v.unit.as_bytes().last() == Some(&b'V')) {
                return Some((i, v));
            }
        }
        None
    }

    /// aux1 / aux2 are the AC / DC parts (AC+DC or AUTO coupling).
    #[inline(never)] // size
    pub fn parts(&self) -> bool {
        self.acdc || self.cpl_auto
    }
    #[inline(never)] // size
    pub fn is_ac(&self) -> bool {
        matches!(self.mode, 0 | 2 | 4 | 5 | 6)
    }
}

/// The sub-mode each function button last used, one byte (`Dmm::sub_mem`,
/// persisted by app.rs in p[0] bits 16..21): bits 0..1 the V coupling and
/// bits 2..3 the A coupling (`Dmm::sub`: DC / AC / AC+DC / AUTO), bit 4 the
/// continuity / diode button on continuity (mode 11), bit 5 the Hz /
/// temperature button on temperature (mode 15). 0 = the stock's entries (DC,
/// DC, diode, Hz), what an older record reads. The ohm button's test current
/// is `ohm_var` (p[2]).
pub mod submem {
    /// `mem` with the sub-mode of stock mode `mode` (coupling `sub`) noted;
    /// the modes without one leave it as it is.
    pub fn note(mem: u8, mode: u8, sub: u8) -> u8 {
        let (shift, mask, v) = match mode {
            0..=3 => (0, 3, sub & 3),
            4..=9 => (2, 3, sub & 3),
            11 | 12 => (4, 1, (mode == 11) as u8),
            14 | 15 => (5, 1, (mode == 15) as u8),
            _ => return mem,
        };
        mem & !(mask << shift) | v << shift
    }
    /// The V (`amp` false) or A coupling to enter with.
    pub fn coupling(mem: u8, amp: bool) -> u8 {
        mem >> if amp { 2 } else { 0 } & 3
    }
    /// The continuity / diode button's mode to enter: 11 or 12.
    pub fn cont_diode(mem: u8) -> u8 {
        if mem & 0x10 != 0 { 11 } else { 12 }
    }
    /// The Hz / temperature button's mode to enter: 14 or 15.
    pub fn hz_temp(mem: u8) -> u8 {
        if mem & 0x20 != 0 { 15 } else { 14 }
    }
}

pub fn button_of(mode: u8) -> Button {
    match mode {
        0..=3 => Button::Volt,
        4..=9 => Button::Amp,
        10 => Button::Ohm,
        11 | 12 => Button::ContDiode,
        13 => Button::Cap,
        _ => Button::HzTemp,
    }
}

fn cal_ok() -> bool {
    rec_u32(4) == 1
}

/// Calibration float at struct offset `off`, `dflt` if missing or not sane.
fn cal(off: u32, dflt: f32) -> f32 {
    let v = f32::from_bits(rec_u32(CAL - SETTINGS + off));
    if cal_ok() && v.is_finite() && v.abs() < 1.0e6 { v } else { dflt }
}

/// FUN_080160c6: EMA that jumps (0.99) when the step exceeds `thr`.
#[inline(never)] // size
fn ema(thr: f32, a: f32, x: f32, y: &mut f32) {
    let d = x - *y;
    let k = if d.abs() < thr { a } else { 0.99 };
    *y += k * d;
}

fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1FBD_1DF5);
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

fn hypot(a: f32, b: f32) -> f32 {
    sqrt(a * a + b * b)
}

/// AC+DC / AUTO: a step down judged on hypot(AC, DC) needs the `other`
/// part (bit 0 AC, bit 1 DC of `Dmm::acdc_known`) measured since the last
/// reset (entry, every unit change): until then it reads 0 and the
/// magnitude is one part alone. TODO "AC+DC / AUTO down-range on one part":
/// a pure AC 1 A on the A shunt read hypot(0, ~0) in the DC phase and could
/// walk down onto the mA / uA shunt (47.5 ohm) with 1 A flowing; 230 V AC
/// into the 6 V / mV range the same way. Up-ranges never wait.
/// Autorange in one step (owner 2026-11-21: "ускорить автопереключение"):
/// the range that repeated single steps would end on, for magnitude `mag`
/// on chain position `i` (`lims`: full scales, rising), up to `hi`, down to
/// `lo`, with the single step's own thresholds (up above `ov` x, down below
/// 0.1 / `ov` x the range), so no new hysteresis.
fn chain_settle(mag: f32, mut i: usize, lims: &[f32], lo: usize, hi: usize, ov: f32) -> usize {
    while i < hi && mag > ov * lims[i] {
        i += 1;
    }
    while i > lo && mag < 0.1 * lims[i] / ov {
        i -= 1;
    }
    i
}

/// AD1 at (or near) its rail: the value is not known, only that it is over.
const AD1_CLIP: f32 = 0.95 * AD1_DIV;

fn acdc_down_ok(known: u8, other: u8) -> bool {
    known & other != 0
}

/// AC+DC part readout: "0L" when |part / full scale| > 1.04 (dmm_v2_6.h:231).
/// The DC mode of a V / A mode (AC+DC reports its readings with it).
fn dc_mode_of(m: u8) -> u8 {
    match m {
        0 | 2 => m + 1,
        4..=6 => m + 3,
        _ => m,
    }
}

/// The AC mode of a DC V / A mode (1 -> 0, 3 -> 2, 7..9 -> 4..6).
#[inline(never)] // size
fn ac_mode_of(dm: u8) -> u8 {
    if dm <= 3 { dm - 1 } else { dm - 3 }
}

#[inline(never)] // size
fn part(x: f32, lim: f32, dec: u8, unit: &'static str) -> Val {
    // The value is kept with the OL flag: BT still sends it (bt_meas_v2_6.h:170).
    Val { v: x, dec, unit, ol: x.abs() / lim > 1.04, ext: false }
}

fn u24(b: &[u8]) -> u32 {
    b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16
}

/// `Dmm::ac_over_until`: how long after the first AC A result of a row an
/// over-range result is taken for the switch step (~5 RMS blocks of
/// 107 ms). The OVERLOAD rule protects against heat (seconds), so this is
/// no exposure; AUTO's up-range after a switch is this much later too.
const AC_OVER_HOLD_MS: u64 = 500;

/// Plain AC mV: the node's peak estimate |LPF| + sqrt(2) x RMS above this
/// many times the range steps up (as an over-range result), the input
/// clipped. The row is DC-coupled (the LPF is the input's DC) and AD2 spans
/// +-1.25 V there (2.08 x 600 mV; x10 on 60 mV). Device 2f56ff9: the 40 Hz
/// 0 / 9.5 V square on V-COM read 0.606 V on 600 mV for 12 s (AC V AUTO,
/// mV-first), under the 1.03 x 600 mV up threshold: the mV input clamps it
/// to a ~0 .. 1.21 V swing, so its RMS cannot reach the threshold; LPF ~0.6
/// V + 1.414 x 0.606 V = ~1.46 V (2.4 x 600 mV; the LPF value is INFERRED
/// from the DC-coupled row, not read on the device). A sine at 600 mV RMS
/// with no DC is 1.41 x the range.
const MV_CLIP_K: f32 = 2.2;
/// After a clip step (MV_CLIP_K), AC V 6 V takes its reference AC part
/// this long after its row write (the AC-coupled row settles first).
const MV_CLIP_SETTLE_MS: u64 = 1500;

/// `Dmm::precond_ms` default (device d2aff22: 100 ms was enough).
const PRECOND_MS: u16 = 100;

fn relay_pa(clk: &mut Clock, arg: u8) {
    // Latching relay pair: 10 ms pulse. 0: PA10=1 PA9=0, 1: PA10=0 PA9=1.
    let (set, clr) = if arg == 0 { (10, 9) } else { (9, 10) };
    unsafe {
        w32(GPIOA + 0x18, (1 << set) | (1 << (clr + 16)));
        modify32(GPIOA + 0x00, (3 << 18) | (3 << 20), (1 << 18) | (1 << 20));
    }
    clk.delay_ms(10);
    unsafe { w32(GPIOA + 0x18, (1 << (9 + 16)) | (1 << (10 + 16))) };
}

#[inline(never)] // size
fn relay_pe(arg: u8) {
    // Shunt select: 0: PE0=1 PE1=0, 1: PE0=0 PE1=1, 2: both 0.
    let bop = match arg {
        0 => (1 << 0) | (1 << (1 + 16)),
        1 => (1 << (0 + 16)) | (1 << 1),
        _ => (1 << (0 + 16)) | (1 << (1 + 16)),
    };
    unsafe {
        w32(GPIOE + 0x18, bop);
        modify32(GPIOE + 0x00, 3 | (3 << 2), 1 | (1 << 2));
    }
}

fn pc7(high: bool) {
    unsafe {
        w32(GPIOC + 0x18, if high { 1 << 7 } else { 1 << (7 + 16) });
        modify32(GPIOC + 0x00, 3 << 14, 1 << 14);
    }
}

/// Frequency counter state (FUN_08013450).
struct Freq {
    next: u64,
    src_alt: bool,
    /// A row with the counter on went out (`write_config`): the gate running
    /// now started at the row write, through the relay / input path settle;
    /// the first counter access after the settle only restarts it
    /// (`freq_restart_fresh`). Device 2026-10-24: DC V -> Hz read 0.00 /
    /// 0.99 / 17.04 / 19.94 Hz on the first READ? of a 40 Hz square.
    fresh: bool,
    /// The source's latest result is a clean, non-zero one (`Freq::take`).
    seen: [bool; 2],
    /// Results in a row without counted edges per source (`Freq::take`).
    zc: [u8; 2],
    /// A value was shown since the restart (`Freq::take`).
    shown: bool,
    last: [f32; 2],
    /// The duty (%) of each source's `last`.
    lastd: [f32; 2],
    change: [f32; 2],
    f_khz: f32,
    duty: f32,
    range: u8,
    /// The running gate's start (a restart), ms (low 32 bits of `now`).
    t0: u32,
    /// SYSCLK ticks of each source's `last` gate (`counter_vals` n).
    lastn: [u32; 2],
    /// Ticks of the shown value's gate (0: none / no signal): `freq_ext`.
    n: u32,
    /// The latest clean result of either source, kHz (NaN after a restart,
    /// 0 after no signal): `Freq::take`'s agreement check.
    prev: f32,
    /// Each source's `last` agreed with the clean result before it.
    conf: [bool; 2],
    /// The pick of the latest `take` is provisional (`Reading::prov`).
    prov: bool,
    /// The counter shows no input above its latest result (`f_khz`; NaN:
    /// none yet) up to `hf_t` (ms, low 32 bits): AC mV's V_GATE
    /// (`mv_vside`). False until the first check of a row's gate.
    hf_ok: bool,
    hf_t: u32,
}

/// Two clean gates in a row agree within this (relative): `Freq::take`.
const FREQ_AGREE: f32 = 0.01;

/// The first counter check after a restart (the stock's 350 ms period:
/// above ~6.7 Hz the gate is over by then, so the update rate is the
/// stock's), ms.
const FREQ_CHECK_MS: u64 = 350;
/// Later checks while the gate still runs, ms.
const FREQ_RECHECK_MS: u64 = 20;
/// A gate that counted nothing (CTB = CTC = 0) this long gives up: no edge
/// in 2.2 s is no signal (a 0.5 Hz input has an edge every 2 s), ms.
const FREQ_NOEDGE_MS: u32 = 2200;
/// A gate with counts but no end gives up after this, ms. A gate takes up
/// to two input periods plus 53.3 ms (the wait for the opening edge, then
/// the 0x40000-tick minimum, then the next edge): 4.05 s at 0.5 Hz; this
/// limit measures down to ~0.45 Hz.
const FREQ_GATE_MAX_MS: u32 = 4400;

/// The longest a gate may run (`gate_check`). With counts (`edges`) the
/// gate opened: the input is there, maybe slower than the value shown (a
/// frequency step down), so FREQ_GATE_MAX_MS. Without counts, with a value
/// shown (`f_khz` > 0) 3.5 of its periods + 150 ms (a gate takes up to two
/// periods + 53.3 ms; the margin covers a missed opening edge, unknown on
/// the chip; a signal gone then reads as no signal about as fast as
/// before), at least FREQ_CHECK_MS, at most FREQ_NOEDGE_MS.
pub(crate) fn gate_limit_ms(f_khz: f32, edges: bool) -> u32 {
    if edges {
        return FREQ_GATE_MAX_MS;
    }
    let p = if f_khz > 0.0 { 3.5 / f_khz + 150.0 } else { FREQ_NOEDGE_MS as f32 };
    (p.fmin(FREQ_NOEDGE_MS as f32) as u32).max(FREQ_CHECK_MS as u32)
}

/// A counter check (`Dmm::freq_gate`).
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub(crate) enum Gate {
    /// Still counting: check again later.
    Wait,
    /// A whole gate: the counts are a result.
    Done,
    /// Given up without counts within `gate_limit_ms` (`Freq::take`).
    Empty,
    /// Given up: nothing counted for the whole FREQ_NOEDGE_MS (no signal).
    Quiet,
    /// Given up with counts: the gate opened but did not end in
    /// FREQ_GATE_MAX_MS (an input below the range, or gone mid-gate).
    Late,
}

/// The HY3131 counter is a reciprocal one (DS-HY3131 14): after the
/// 0x40000-tick minimum (CTA overflow) it counts on until CTB holds a whole
/// number of input cycles, then stops (CTF). So a gate is over when CTA is
/// past the overflow and stands still between two reads (`cta`, `cta2`)
/// with cycles counted; its length then follows the input, not a fixed
/// window. Else it waits up to `gate_limit_ms` (`el_ms` since the restart).
pub(crate) fn gate_check(ctc: u32, ctb: u32, cta: u32, cta2: u32, el_ms: u32, f_khz: f32) -> Gate {
    if ctr_valid(ctb, cta) && cta == cta2 {
        return Gate::Done;
    }
    let edges = ctb > 0 || ctc > 0;
    if el_ms < gate_limit_ms(f_khz, edges) {
        return Gate::Wait;
    }
    if edges {
        Gate::Late
    } else if el_ms >= FREQ_NOEDGE_MS {
        Gate::Quiet
    } else {
        Gate::Empty
    }
}

/// The extra (small) digit of a frequency readout `v` (display units, `dec`
/// decimals) from a gate of `n` SYSCLK ticks: the reciprocal count resolves
/// v / n (one tick of the gate), shown when that is at most one count of the
/// extra digit, 10^-(dec+1). E.g. 10 Hz (one 100 ms period, n = 491520):
/// 0.00002 Hz <= 0.0001 Hz, 10.0000 Hz; 50 Hz (three periods, 60 ms):
/// 0.00017 Hz > 0.0001 Hz, 50.000 Hz.
pub(crate) fn freq_ext(v: f32, dec: u8, n: u32) -> bool {
    let mut w = 1.0f32;
    for _ in 0..=dec {
        w *= 0.1;
    }
    n > 0 && v >= 0.0 && v / n as f32 <= w
}

/// `Freq::take`: what this gate's result lets the frequency mode show.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum FreqPick {
    /// Nothing yet (no reading: the display keeps "--", READ? waits).
    None,
    /// The source's `last` value.
    Src(usize),
    /// No signal: both sources counted no edges (0.000 Hz).
    NoSignal,
}

impl Freq {
    /// The sources start over (a row write, `poll_freq_mode`).
    fn restart_sources(&mut self) {
        self.seen = [false; 2];
        self.zc = [0; 2];
        self.shown = false;
        self.change = [1e6; 2];
        self.prev = f32::NAN;
        self.prov = false;
    }

    /// One gate's result of source `i` (`f` kHz, duty `d` %, `ok`: a whole
    /// gate with counted edges, `ctr_valid`). Device d2aff22 (2026-10-24):
    /// after every Hz entry source 0 (0xf0) read 0 Hz / 0 % in its first
    /// gates and was shown (0.000 Hz in amber, into READ? and MIN / AVG)
    /// until source 1 won at 2.42 s. So a gate without edges is no result:
    /// the source drops out (`seen` false) and the other one shows; a
    /// glitch (`freq_glitch`) is no result either. 0.000 Hz (no signal)
    /// only once both sources counted nothing NO_SIGNAL_N times in a row
    /// (once each after a value was shown: the signal went away).
    /// `n`: the gate's SYSCLK ticks; `quiet`: a gate that counted nothing
    /// for FREQ_NOEDGE_MS (`Gate::Quiet`) counts as NO_SIGNAL_N empty
    /// gates of both sources (they count the same node; a source with a
    /// clean value still shows it): no signal after one such gate, ~2.9 s
    /// from an entry (four 2.2 s gates would be ~9 s). A gate given up with
    /// counts (`edges`) is no result and no "no signal" either.
    ///
    /// Device 2026-10-26 (MR9270 square 1 Hz -> 0.5 Hz): a gate across the
    /// step read 1.402781 Hz (final) for ~8 s, then 0.000 Hz, 0.500022 Hz
    /// from ~12 s. So once a value was shown, a clean result is final
    /// (`conf`) only within FREQ_AGREE of the clean result before it (either
    /// source); else the pick is provisional (`prov`: grey, not in READ? /
    /// statistics) until the next gate agrees. No signal right after a
    /// frequency is provisional, final from the next empty gate: on the
    /// device the MR9270's output paused across a step (0.000 Hz final for
    /// ~6 s after 1 -> 0.5 Hz with a quiet gate final at once; the pause is
    /// INFERRED from that).
    fn take(&mut self, i: usize, f: f32, d: f32, n: u32, g: Gate) -> FreqPick {
        const NO_SIGNAL_N: u8 = 2;
        let glitch = freq_glitch(f, d);
        let quiet = g == Gate::Quiet;
        if g != Gate::Done || f <= 0.0 {
            self.seen[i] = false;
            if quiet {
                self.zc = [self.zc[0].max(NO_SIGNAL_N), self.zc[1].max(NO_SIGNAL_N)];
            } else if g != Gate::Late {
                self.zc[i] = self.zc[i].saturating_add(1);
            }
            self.change[i] = 1e6;
        } else if glitch {
            // Edges missed: neither a value nor "no signal"; the last clean
            // value stays the source's.
            self.change[i] = 1e6;
            self.zc[i] = 0;
            if self.seen[i] {
                // A source whose latest gate glitched does not show now.
                self.seen[i] = false;
            }
        } else {
            // A source's first clean result has no change to rank it by
            // (1e6: shown only while it is the one source with a result).
            self.change[i] = if self.seen[i] { freq_change(f, d, self.last[i]) } else { 1e6 };
            // Agreeing with the other source's latest result confirms that
            // one too (two gates in a row).
            let p = self.prev;
            let ok = !(p > 0.0) || (f - p).abs() <= FREQ_AGREE * p;
            self.conf[i] = ok;
            if ok && self.last[1 - i] == p {
                self.conf[1 - i] = true;
            }
            self.prev = f;
            self.last[i] = f;
            self.lastd[i] = d;
            self.lastn[i] = n;
            self.seen[i] = true;
            self.zc[i] = 0;
        }
        let pick = match freq_best(self.seen, self.last, self.change) {
            Some(b) => FreqPick::Src(b),
            None => {
                let n = if self.shown { 1 } else { NO_SIGNAL_N };
                if self.zc[0] >= n && self.zc[1] >= n { FreqPick::NoSignal } else { FreqPick::None }
            }
        };
        match pick {
            FreqPick::None => return pick,
            FreqPick::Src(b) => self.prov = !self.conf[b],
            FreqPick::NoSignal => {
                // The next value is final at once (as at an entry).
                self.prov = self.f_khz > 0.0;
                self.prev = 0.0;
            }
        }
        self.shown = true;
        pick
    }
}

/// HY3131 counter registers (CTC R15..17, CTB R18..1A, CTA R1B..1D) ->
/// (frequency kHz, duty %). n = CTA + 0x40000 ticks of the 4.9152 MHz time
/// base (CTA restarts at 0xfc0000), CTB input periods, CTC high ticks.
pub(crate) fn counter_vals(ctc: u32, ctb: u32, cta: u32) -> (f32, f32) {
    let n = cta as f32 + 262_144.0;
    (ctb as f32 / n * 4915.28, ctc as f32 / n * 100.0)
}

/// A counter result that cannot be a clean measurement: input periods
/// counted (f > 0) but the input never seen low during the gate (duty
/// shown as 100.0 %, >= 99.95). (The low side is not rejected: real narrow
/// pulse trains below 0.5 % duty exist.) Device 2026-10-21 (40 Hz square, AC+DC
/// -> Hz): for ~11 s one counter source read 1/3 and 2/3 of the frequency
/// with duty 100 % (edges missed while the input path settles); its results
/// must neither win the source choice nor reach the readout / MIN / AVG.
pub(crate) fn freq_glitch(f_khz: f32, duty: f32) -> bool {
    f_khz > 0.0 && duty >= 99.95
}

/// Frequency mode source choice (FUN_08013450's two counter sources): the
/// one whose result changed least since its previous one. A glitch result
/// (`freq_glitch`) or no signal counts as a change of 1e6.
pub(crate) fn freq_change(f_khz: f32, duty: f32, last: f32) -> f32 {
    if f_khz == 0.0 || freq_glitch(f_khz, duty) { 1e6 } else { (f_khz - last).abs() }
}

/// The source to show (`poll_freq_mode`) among those with a clean result
/// (`seen`): None without one, the one alone, else the smaller change -
/// except that a source at 1/2, 1/3 or 2/3 of the other (+-0.5 %) loses:
/// missed edges (the device's 13.3 / 26.7 Hz of 40 Hz, one or two of the
/// gate's three edges missed). Both sources count the same node, so such a
/// ratio between them is not the signal.
pub(crate) fn freq_best(seen: [bool; 2], last: [f32; 2], change: [f32; 2]) -> Option<usize> {
    match seen {
        [false, false] => return None,
        [true, false] => return Some(0),
        [false, true] => return Some(1),
        _ => {}
    }
    let hi = (last[1] > last[0]) as usize;
    let (lo, hv) = (last[1 - hi], last[hi]);
    if lo > 0.0 && [0.5f32, 1.0 / 3.0, 2.0 / 3.0].iter().any(|&k| (lo - k * hv).abs() <= 0.005 * k * hv) {
        return Some(hi);
    }
    Some((change[1] < change[0]) as usize)
}

/// A counter read is a whole gate with counted edges: CTB > 0, and CTA past
/// its overflow (it counts up from the 0xfc0000 preset; at or above it the
/// 53.3 ms have not run out, the counts are a gate in progress).
pub(crate) fn ctr_valid(ctb: u32, cta: u32) -> bool {
    ctb > 0 && cta < 0xFC_0000
}

/// Restart the HY3131 counter on source `src` (R20 without ENCTR): ENCTR
/// off, the gate preset CTA = 0xfc0000 (0x40000 SYSCLK = 53.3 ms), ENCTR on.
/// The ramp rows' counter from CTA 0: a 3.4 s gate (`ctr_restart`'s
/// 0xFC0000 stops it after 262 144 ticks, 53 ms; device bc205357+).
/// The ramp comparator's rate (`Dmm::cap_ctr`): `acc` the periods (CTB) and
/// 4.9 MHz ticks (CTA) of the earlier counter windows on this row and class,
/// `ctb` / `cta` the running window's. Returns the sums to keep when the
/// window ends (CTA over 8e6, ~1.6 s: the caller restarts the counter), that
/// end, the rate (kHz) and the periods. Sums over 2^30 ticks (~218 s) are
/// halved first: a steady capacitor's sums kept growing and the tick sum
/// wrapped after ~874 s, which read as a ramp too fast for the range.
fn cap_ctr_rate(acc: (u32, u32), ctb: u32, cta: u32) -> ((u32, u32), bool, f32, u32) {
    let (mut ab, mut an) = acc;
    let tb = ab + ctb;
    let khz = match an as u64 + cta as u64 {
        0 => 0.0,
        tn => tb as f32 / tn as f32 * 4915.28,
    };
    let restart = cta > 8_000_000;
    if restart {
        if an > 1 << 30 {
            ab /= 2;
            an /= 2;
        }
        ab += ctb;
        an += cta;
    }
    ((ab, an), restart, khz, tb)
}

fn cap_ctr_restart() {
    hy::write(0x20, &[0x50]);
    hy::write(0x1B, &[0x00, 0x00, 0x00]);
    hy::write(0x20, &[0x52]);
}

fn ctr_restart(src: u8) {
    hy::write(0x20, &[src & !2]);
    hy::write(0x1B, &[0x00, 0x00, 0xFC]);
    hy::write(0x20, &[src | 2]);
}

/// Frequency auto range for `f` kHz; x = factor * over (6.18 kHz at 60000
/// counts): range r spans up to x * 10^(r-2). Above 10000 x: `prev`.
pub(crate) fn freq_range_for(f: f32, x: f32, prev: u8) -> u8 {
    FREQ_DEC.iter().position(|&d| f < x * d).map_or(prev, |r| r as u8)
}

/// Frequency readout for `f` kHz in range `ri`. The stock notes give
/// printf format indices (fmt k = "%7.(4-k)f": Hz fmt ri+1, kHz fmt ri-2,
/// MHz fmt ri-5; aux one digit less), so the decimals are 4 - fmt, as in the
/// other functions: 60.000 Hz, 600.00 Hz, 6.0000 / 60.000 / 600.00 kHz,
/// 6.0000 / 60.000 MHz. (Using fmt as the decimals showed 0.7 kHz as "1".)
pub(crate) fn freq_val(f: f32, ri: u8, aux: bool) -> Val {
    let ri = ri as i32;
    let a = aux as i32;
    let (v, dec, unit) = if ri < 2 {
        (f * 1000.0, 3 - ri - a, "Hz")
    } else if ri < 5 {
        (f, 6 - ri - a, "kHz")
    } else {
        (f * 1e-3, 9 - ri - a, "MHz")
    };
    Val::new(v, dec.clamp(0, 4) as u8, unit)
}

/// Capacitance ramp state (r5..r7).
struct CapRamp {
    discharging: bool,
    prev_v: f32,
    prev_t: u64,
    med: [f32; 5],
    med_i: usize,
    class: u8,
    buf: [f32; 35],
    n: usize,
    cmp: Option<bool>,
    first: bool,
}

pub struct Dmm {
    model: u8,
    mode: u8,
    /// m+5 == 2: AC+DC. `phase_n` = S+10 (readings left in this phase),
    /// `dc_val` = S+0x20 / m+0xcc (last DC part), `ac_raw` = S+0x1c.
    acdc: bool,
    phase_n: u8,
    dc_val: f32,
    ac_raw: f32,
    /// AC+DC parts measured since the last reset (bit 0 AC, bit 1 DC): no
    /// reading until both are, so the first value (and a SCPI MEAS) is never
    /// |DC| or |AC| alone (the stock shows hypot(0, DC) at first).
    acdc_seen: u8,
    /// AC+DC parts measured since the last `reset_values` (entry, every
    /// unit change), bit 0 AC, bit 1 DC: `acdc_seen` without its range-change
    /// clear (`ac_settle_start`); updated by `parts_known`. Until a part is
    /// known it reads 0 (`reset_values`), so the magnitude is the other
    /// part alone: no step down on it (`acdc_down`).
    acdc_known: u8,
    /// AC+DC / AUTO: the AC part is settling after a range change since
    /// this time (0: not), `acs_prev` = the previous AC result in it (< 0:
    /// none yet), `acs_flat` = results in a row that did not fall. See
    /// ACS_STEP.
    acs_t0: u64,
    acs_prev: f32,
    acs_flat: u8,
    /// `acs_tp` = when `acs_prev` came, `acs_d` = how much it fell from
    /// the one before in the same AC phase (< 0: unknown), `acs_dc` = the
    /// last DC part used (NaN: none on this range; an input step, ACS_DC_STEP).
    acs_tp: u64,
    acs_d: f32,
    acs_dc: f32,
    /// The settle running is for an input step (not a range change): the
    /// AC part held is stale, so the DC phase steps no range down on it.
    acs_step: bool,
    /// DC conversions after a range change (`vet_ad1`, VET_*): results still
    /// to vet, results held so far, the previous conversion on this range
    /// (i32::MIN: none yet).
    vet_left: u8,
    vet_held: u8,
    vet_prev: i32,
    /// Conversions still to drop after an R22 change soon after a row
    /// write (R22_DROP_*; DC V / A `osr`, the ohm in-range OSR), and the
    /// time of the last row write (`set`).
    r22_drop: u8,
    row_t: u64,
    /// Plain DC V / A: the conversion before this one on the row was over
    /// range (`over_ok`).
    over_prev: bool,
    /// Plain AC A: the row write whose results are still vetted (ms, 0 =
    /// vetted; `aca_vet`) and the previous result on the row (NaN: none).
    aca_vet_t: u64,
    aca_prev: f32,
    /// Plain AC V: this row came from a range step (ACV_DC_*).
    acv_vet: bool,
    /// The reading of this poll is provisional by G7 only (`acdc_reading`).
    prov_side: bool,
    /// AC+DC: the first DC result of the run asking for a step down (ms, 0
    /// none; ACDC_DOWN_MS).
    down_t: u64,
    /// A range or function change since the last reading (READ? / FETCh?
    /// answer +9.91E37 meanwhile, `reading_pending`).
    rd_pending: bool,
    /// AUTO coupling (sub-mode 3; `acdc` is set too: the AC+DC alternation
    /// measures both parts): `auto_ac` the part shown (true = AC), `auto_n`
    /// cycles evaluated since the last reset (0: none yet, each reading then
    /// takes the plain rule), `auto_votes` consecutive cycles that wanted the
    /// other part (`auto_eval`), `auto_total_si` |total| of the last reading
    /// in SI (the sentinel / OVERLOAD checks look at the whole signal);
    /// `auto_t0` since when (ms, 0 not) the first decision waits for a
    /// settled AC part, `auto_prev` the AC part at the last evaluation.
    cpl_auto: bool,
    auto_ac: bool,
    auto_n: u8,
    auto_votes: u8,
    auto_t0: u64,
    auto_prev: f32,
    auto_total_si: f32,
    range: i8,
    manual: bool,
    /// m+6: V autorange (bit0 mV->V, bit1 V->mV); m+7: A (1 mA..A, 3 uA..A).
    v_auto: u8,
    a_auto: u8,
    /// m+8: ohm variant (selects f10_p8set when 1).
    ohm_var: u8,
    /// The last sub-mode of each function button (`submem`).
    sub_mem: u8,
    /// S+0x40: no reading accepted before this time.
    deadline: u64,
    /// Time of the last function change (`set`): ohm steps down one range
    /// at a time until OHM_SINGLE_MS after it (`poll_ohm`).
    entry: u64,
    /// Plain AC mV left on a clip (MV_CLIP_K): 0 = none, < 0 = AC V 6 V
    /// settling (since `row_t`), > 0 = AC V 6 V's AC part then (V, the
    /// reference). While set, AC V 6 V does not step down to mV (the AC V
    /// row is AC-coupled: a DC that clipped mV is not seen there, so the
    /// down rule would bring it back into the clip); cleared once the AC
    /// part moves off the reference (the input changed) or on a function
    /// change (`mv_clip_holds`).
    mv_clip: f32,
    /// Continuity's jack check phase (`cont_jack`: 0 none, 1 settle, 2
    /// window, 3 back) and the row's R25 to restore.
    jwin: u8,
    /// Continuity / diode: the last reading that was not OL (V-COM closed by
    /// something; V_GATE, `CLOSED_HOLD_MS`); 0 none.
    closed_t: u64,
    r25: u8,
    prev_ad1: i32,
    r22: u8,
    ohm_settled: bool,
    /// Ohm vet (OHM_VET_*): the last conversion of this row (kohm, raw;
    /// INFINITY = OL, NaN = none since the row write) and whether two in a
    /// row agreed on it (its conversions are final from then on).
    ohm_prev: f32,
    ohm_ok: bool,
    /// Two conversions of this row agreed (not the OHM_VET_MAX_MS escape):
    /// what the fuse check decides on.
    ohm_agreed: bool,
    /// Time of this row's write (ms; OHM_VET_MAX_MS).
    ohm_t0: u64,
    /// Ohm autorange (`poll_ohm`, OHM_BAND): this row was reached by a step
    /// down from range `ohm_down_r` (-1: not, or an in-range conversion
    /// came since), which read `ohm_down_k` kohm; and range `ohm_blk_r`
    /// (-1: none) is held against a step down while it reads within
    /// OHM_BAND of `ohm_blk_k` kohm. Both end at the next row write (`set`).
    ohm_down_r: i8,
    ohm_down_k: f32,
    ohm_blk_r: i8,
    ohm_blk_k: f32,
    /// Plain AC: the AC filters were reset (entry, range step); the next
    /// used result seeds them (`f_ac`, `f_lpf`) instead of the EMA's 0.99
    /// step from 0, which read 1 % low and took ~1 s to close.
    ac_seed: bool,
    /// Plain AC V / mV after that reset: the results to drop before the seed. 2 =
    /// the first poll past the settle: its INTF read clears the flags of a
    /// block the chip latched during the settle (device 185c066: DC V -> AC
    /// V read 0.707 x the input, half the window before the AC reached the
    /// node); 1 = the next result, whose window began before that read.
    ac_lead: u8,
    /// AC+DC mV: the last DC phase result's magnitude was over the range
    /// (`mv_vside`); plain DC mV: the last result was (its V_GATE).
    mv_dc_drv: bool,
    f_ac: f32,
    f_lpf: f32,
    f_dc: f32,
    f_diode: f32,
    f_cap: f32,
    cap_c: f32,
    cap_cnt_up: u8,
    cap_cnt_dn: u8,
    cap_cnt_small: u8,
    /// Ramp ranges: polls in a row without a ramp (`CAP_DV_MIN`).
    cap_idle: u8,
    /// Ramp ranges, before a range's first value: slope samples over the
    /// range in a row, and the last candidate value (uF; `poll_cap`).
    cap_over: u8,
    cap_cand: f32,
    cap_prev_raw: f32,
    cap_over_n: u8,
    cap_under: u8,
    /// The last 3 polls' own slope C (uF) and the polls of this range.
    cap_inst: [f32; 3],
    cap_inst_n: u8,
    /// The last ramp result of this range per direction (down, up).
    cap_pair: [Option<f32>; 2],
    /// The last CAP_RING polls' own slope C (uF), their directions (bit i
    /// = up), the polls so far; the direction ratios (down, up) and
    /// whether a pair set them; the discharge's start (ms).
    cap_ring: [f32; CAP_RING],
    cap_ring_up: u8,
    cap_ring_n: u8,
    cap_ratio: [f32; 2],
    cap_ratio_ok: bool,
    cap_dis_t: u64,
    /// Ramp range steps before a value (`CAP_HOPS_MAX`).
    cap_hops: u8,
    /// Final values in a row within 2 %, and the switch to class 2 done.
    cap_agree: u8,
    cap_cls2: bool,
    /// Adaptive class: the narrowest one allowed (`CAP_WIDEN`; 0 any).
    cap_cls_min: u8,
    /// The last CAP_DVH polls' dV on this row (`cap_dv_ref`).
    cap_dvh: [f32; CAP_DVH],
    cap_dvh_n: u8,
    /// The ramp V's highest / lowest in this half ramp and the one before
    /// (from the comparator turns), the half ramps seen (0 .. 2).
    cap_vext: [f32; 4],
    cap_vext_n: u8,
    /// Comparator turns seen during the polls without a ramp.
    cap_idle_flips: u8,
    /// The polls (own slope C) of the last two half ramps, their
    /// directions (bit i = up), how many, how many of them the earlier
    /// half's; the first value from them (`poll_cap`, 0 = none yet).
    cap_half: [f32; CAP_HALF_MAX],
    cap_half_up: u32,
    cap_half_n: u8,
    cap_half_prev: u8,
    cap_first_v: f32,
    /// Same-range restarts for another capacitor (DBG:CAP? field 17).
    cap_swaps: u8,
    /// The discharge's first sample in the slope window (mV, 0 = none) and
    /// its time (ms).
    cap_dis_pv: f32,
    cap_dis_pt: u64,
    /// The discharge's estimate (uF, 0 = none) over >= CAP_DIS_BASE_MS:
    /// the range at the discharge's end and the grey value until the
    /// ramp's own agrees (`poll_cap_in`); cleared at the first final value.
    cap_dis_c: f32,
    /// The last grey value shown (uF, 0 = none), shown instead of dashes
    /// until a final value (`poll_cap`).
    cap_grey: f32,
    /// The next ramp poll is the first after a row write (its dV spans
    /// the switch): no slope sample from it.
    cap_row_new: bool,
    /// Discharge experiment: the node voltage read in progress (DC V row,
    /// conversions seen), the mode in force, the node voltage read (V,
    /// NaN = none), the last node sample (mV), the times it fell back to 0.
    cap_pre: bool,
    cap_pre_n: u8,
    /// The last DC V read before the discharge (two must agree).
    cap_pre_v: f32,
    /// The 50 ms ramp samples' fit (`CapSeg`).
    cap_seg: &'static mut CapSeg,
    /// The discharge's estimate is the final value (until the ramp's), its
    /// estimate over CAP_DIS_FIN_MS.
    cap_dis_fin: bool,
    /// The discharge samples' line fit from the anchor: n, sum t, sum V,
    /// sum t^2, sum t V (t in ms from the anchor).
    cap_dis_ls: [f32; 5],
    /// A final value from the 50 ms fits on this range: the poll's ring no
    /// longer sets the value.
    cap_seg_ok: bool,
    /// The ramp's comparator periods (CTB) and SYSCLK ticks (CTA) summed
    /// over the counter's restarts on this row and class.
    cap_ct_b: u32,
    cap_ct_n: u32,
    /// A manual ramp range measured on a lower row (the ramp too fast for
    /// its 50 ms samples): the range shown (`range`, `cap_val`).
    cap_disp: Option<i8>,
    cap_dis_e1: f32,
    cap_dis_et: u64,
    cap_dis_on: u8,
    cap_dis_v0: f32,
    cap_dis_last: f32,
    cap_dis_abort: u8,
    /// This discharge: the voltage read done, samples in a row below
    /// cap_dis_end, the node seen at the clamp (charged), the last ramp
    /// result while waiting for two to agree (`CAP_CHG_AGREE`).
    cap_pre_done: bool,
    cap_dis_low: u8,
    cap_dis_chg: bool,
    cap_chg_prev: f32,
    /// The stall check's reference sample (mV) and its time (ms, 0 = none).
    cap_stall_v: f32,
    cap_stall_t: u64,
    /// The discharge ended on a flat node (`CAP_STALL_MV`): a resistive
    /// load; no ramp then counts as a short (`poll_cap_in`).
    cap_dis_res: bool,
    /// The range of the last capacitance value: AUTO starts there when it
    /// is a ramp range (`select`), not from 60 nF (0.9 s of oscillator
    /// steps before 600 uF).
    cap_last: i8,
    /// DBG:CAP? (`cap_info`): the last poll's V (mV), dV (mV), dt (ms),
    /// median dV, per-poll C (uF), oscillator C (uF).
    cap_dbg: [f32; 6],
    ramp: CapRamp,
    beep_class: u8,
    beep_e: u8,
    beep_next: u64,
    beep_n: u8,
    /// The beeper's condition (`beeping`): continuity, CTSTA ACPO as last
    /// read; diode, the pattern's last on / off (`diode_beep`).
    beep_on: bool,
    t_phase: u8,
    t_code_a: i32,
    t_cj: f32,
    /// Temperature correction (owner 2026-11-28, `tc_apply`): on / off
    /// (Settings > Multimeter), ppm / C x 10 per range (`tc_idx`: DC mV 60 m,
    /// 600 m, DC V 6..1000, ohm 60 .. 60 M, 600 M), T0 (C x 100 from 25 C).
    pub tc_on: bool,
    /// The status bar's temperature (a tap on it, owner 2026-11-29): on =
    /// the sensor read once a minute; off = no read (no gap in the
    /// readings) unless the correction is on.
    pub bar_t: bool,
    /// The last reading was OL or a DC voltage of 30 V or more: no sensor
    /// read (its ~2.5 s without a new reading) while it may be hazardous.
    ts_hv: bool,
    /// The external NTC (App::tick from power.rs; NaN = none), its time
    /// (ms).
    ntc_t: f32,
    ntc_at: u64,
    tc_coef: [i16; TC_N],
    tc_t0: i16,
    /// The 10 A shunt's self-heating (owner 2026-11-29, `sh_apply`, with
    /// `tc_on`; coefficients in tc_coef[TC_SH..]): the fast / slow states,
    /// the last update (ms).
    sh_x: [f32; 2],
    sh_t: u64,
    /// The HY3131 sensor read inside DC V / mV / ohm (`ts_step`): phase
    /// (0 = idle), next due, the row's R33 to put back.
    ts_ph: u8,
    ts_due: u64,
    /// The row's TS_REGS values, put back after the read.
    ts_regs: [u8; TS_REGS.len()],
    freq: Freq,
    seq: u32,
    pa_now: Option<u8>,
    /// Analog DMM rail (PE2) off: no polling (App::update_rails).
    suspended: bool,
    /// Rail wake: `start` once the rail has settled (0 = none pending).
    wake_at: u64,
    /// Stall watchdog (`watchdog`): last reading / (re)start, last poll,
    /// next check (ms); restarts after a lost row / a long silence.
    wd_t: u64,
    wd_poll: u64,
    wd_chk: u64,
    /// R2A..R31 of the row last written (`write_config`, `pw_write_config`):
    /// the bytes nothing rewrites while a row runs.
    chk: [u8; 8],
    /// SYST:RAIL:STATe? counters: rail wakes, lost-row and silence restarts.
    pub wd_n: [u16; 3],
    /// Temperature sensor (T_NAMES index), per-sensor offsets (0.1 C; the
    /// TC one is applied to the cold junction), user NTC R25 (ohm) / Beta.
    t_sensor: u8,
    t_offs: [i16; 7],
    /// Temperatures (main, cold junction) in deg F instead of deg C.
    t_f: bool,
    ntc_user: (f32, f32),
    /// ms of the last cold-junction measurement (0 = never).
    t_cj_at: u64,
    /// Resistive sensors: filtered C, last R (ohm), range-change votes.
    t_ema: f32,
    t_res: f32,
    t_votes: u8,
    /// +1 digit: moving average of the raw codes (`avg_cfg`); `avg_skip`
    /// drops the first conversion after the OSR was switched to 0x17.
    avg: Avg,
    avg_skip: bool,
    /// Conversions in the mean of the reading being produced (Reading::avg_n).
    avg_n: u8,
    /// AC+DC diagnostic: the last ACDC_DIAG_N AC phases (ring), the number
    /// of AC phases seen, and whether the current AC phase is being logged.
    diag: [AcPhaseDiag; ACDC_DIAG_N],
    diag_k: u32,
    diag_on: bool,
    /// Diagnostic: time of the previous logged result, counter restarts since.
    diag_t: u64,
    diag_ctr: u8,
    /// FR-05 conversion rate (persisted).
    rate: Rate,
    /// FAST in DC V / mV / A: the unchopped AD1's offset (fastvos.rs; in
    /// SRAM, `fast_static`).
    fast: &'static mut Fast,
    /// Time of `poll` (ms), for the interval measurements below.
    t_poll: u64,
    /// Last reading / last AD1 conversion (ms; None: the next interval spans
    /// a config write and is not counted) and their measured mean intervals.
    t_rd: Option<u64>,
    period_ms: f32,
    t_conv: Option<u64>,
    conv_ms: f32,
    /// `avg_n` of the latest reading (`avg_n` itself is per poll).
    rd_avg_n: u8,
    /// Wrong-connection sentinel (sentinel.rs), the mode its history
    /// belongs to, R29 of the row (peak-hold restart), the last ohm /
    /// continuity / diode result was one only a source gives (LIVE?).
    pub sent: Sentinel,
    sent_mode: u8,
    r29: u8,
    /// DC V 6 V's AC? alternation: R21 for the PB1 window (the row's) and
    /// for the V-tap window (the stock row's, sentinel R21_DCV_PB1).
    r21: (u8, u8),
    /// Last peak-hold harvest in `poll` (frequency, AD2 kinds), ms.
    pk_t: u64,
    /// AC V with the DC? alternation: ENPKH back on at this time (ms; 0 =
    /// none pending): the AD1 conversion in flight at an input switch must
    /// not reach the hold.
    pkh_due: u64,
    /// A row went out (`write_config`) and the sentinel has not been
    /// re-armed since (`sent_rearm`, the first poll past the settle).
    sent_arm: bool,
    /// When the relay last left the ohm network for the V/A path, or the
    /// chip restarted (`start`) (ms; sentinel::OHM_EXIT_*), None before.
    ohm_exit_t: Option<u64>,
    /// Before a DC A family row is entered while `a_blind` (and V-JACK?
    /// is enabled), the temperature row runs for this long (ms; default
    /// PRECOND_MS; DBG:SENTinel:PRECond <ms>, RAM only, 0 = off). Device
    /// 40728b8: a real 24 V on V-COM read CTSTA 0x70 / 0x50 in DC A only
    /// when TEMP came before (DC V 60 V+, the ohm rows and a chip restart
    /// left the A row reading 0). Device d2aff22: 100 / 300 / 1000 ms of
    /// it brought V-JACK? back at 1.9 / 2.1 / 2.8 s after DC V 60 V and
    /// after RES, with no false hit at 5 V or with the source off. Cost:
    /// the relay pulse there and back (2 x 10 ms) and the blocked loop.
    pub precond_ms: u16,
    /// The last row that changes the V-tap network state seen in DC A was
    /// not the temperature row (DC V 60 V+, ohm / continuity / diode / cap
    /// / frequency rows, a chip restart): see `precond_ms`.
    a_blind: bool,
    /// Plain AC A: over-range results are held back until this time (ms;
    /// 0 = set at the first result after the next row write: + AC_OVER_HOLD_MS),
    /// `poll_ac`.
    ac_over_until: u64,
    live: bool,
    /// OVERLOAD latch (doc 4.3 / 4.7, sentinel::overload_trips): None = not
    /// in force.
    ovl: Option<Ovl>,
    /// Time of the last timed OVERLOAD release (None: none yet).
    ovl_rel_t: Option<u64>,
    /// A-jack protection (doc 4.8): the probe (OP2 / AD2 peak on PB2) is
    /// in the row; the latch (the A jack on the 10 mohm shunt).
    probe: bool,
    /// The probe's row was just written: the AD2 peak hold is cleared once
    /// it settled (sentinel::PROBE_SETTLE_MS) before its first window counts.
    probe_settle: bool,
    /// The probe's out-of-family windows (sentinel::probe_glitch): 1 = the
    /// last window was one, 2 = ... and the one after it is skipped too.
    probe_glitch: u8,
    aprot: Option<AProt>,
    /// Fuse check in progress (`fuse_start`) and the last result.
    fuse_job: Option<FuseJob>,
    fuse_res: sentinel::FuseRes,
    /// Power meter state and settings (powermeter.rs).
    pub pw: &'static mut Pw,
    /// AC+DC method (acdcm.rs; DBG:ACDC:METH, RAM only; feature `acdc-meth`).
    #[cfg(feature = "acdc-meth")]
    pub am: &'static mut am::Am,
    /// AC+DC event trace (acdctr.rs; DBG:ACDC:TRACE, RAM only, off at boot).
    pub tr: &'static mut tr::Trace,
    /// Burden voltage readout in the A functions (Settings > Multimeter "Burden
    /// voltage", SCPI DISP:BURD; `burden_val`): I x the shunt's R_path in
    /// aux1 (DC) / aux2 (AC, instead of the duty cycle).
    pub burden_show: bool,
    /// Ohm readings below 0 shown (Settings > Multimeter "Negative ohm", SCPI
    /// RES:NEG; `poll_ohm`): the factory offset subtracted without the
    /// stock clamp at 0, so shorted leads read e.g. -0.028 ohm.
    pub ohm_neg: bool,
    /// Ohm null (Resistor Settings "Null"; `poll_ohm`): the test leads'
    /// resistance in ohm, taken off every ohm reading of r0..r6, independent
    /// of REL. 0 = off. The active one of `null_cells` (owner 2026-12-18:
    /// three lead pairs; persist p[11] bits 16..31 cell 1, p[67] cells 2 /
    /// 3, p[68] the active cell).
    ohm_null: f32,
    null_cells: [f32; 3],
    /// The active cell, 1..3; 0 = off.
    null_sel: u8,
    /// The last ohm reading before the null (ohm; a long press on Null
    /// stores it).
    ohm_raw: f32,
    /// The experimental 600 Mohm range (r7, `poll_ohm600`).
    pub o6: Ohm600,
    /// OCOMP (Resistor Settings "OCOMP", SCPI RES:OCOM; persist p[68] bit
    /// 15): two source levels per reading on r0..r3 (`ocomp_active`,
    /// ocomp.rs). Its code is in region D: on only with the overlay (the
    /// app sets it through `set_ocomp` or the settings load, both gated by
    /// `ovl::ok()`).
    pub ocomp: bool,
    oc: ocomp::Ocomp,
}

/// Fuse check (`Dmm::fuse_start`): what to go back to, start time, ohm
/// readings seen.
#[derive(Clone, Copy)]
struct FuseJob {
    func: u8,
    back: Option<(u8, i8)>,
    t0: u64,
    n: u8,
}

/// Fuse check: the final ohm readings taken (the last one decides) and the
/// time limit. Only a final reading of the 600 ohm row whose vet saw two
/// conversions agree counts (OHM_VET_*), never the n-th raw conversion:
/// designed when the ohm entry waited 2.5 s, the third conversion after the
/// fast entry (150 ms, 6bc494a) could still be charging the node (owner on
/// ea73ea5: 18 ohm instead of 48, "Check leads").
const FUSE_READINGS: u8 = 1;
const FUSE_TIMEOUT_MS: u64 = 8000;

/// A-jack protection latch (`aprot_poll`): `ack` = the user chose a
/// function / range / AUTO since the trip; the probe below
/// sentinel::APROT_GONE_A since `low_since`.
#[derive(Clone, Copy)]
struct AProt {
    ack: bool,
    low_since: Option<u64>,
}

/// OVERLOAD latch: the uA / mA shunt overloaded and the meter went to the
/// 10 A shunt. Shunts `barred` and above (sentinel::shunt_of numbering: 1
/// mA, 2 uA) stay out of the autorange until the user picks a range /
/// function / AUTO, or the current stays below `thr` for
/// sentinel::OVL_RELEASE_MS; then `back` (the manual range it left: DMM
/// mode / range, or the power meter's I index) is restored, or (auto) the
/// autorange may use the barred shunt again.
#[derive(Clone, Copy)]
struct Ovl {
    barred: u8,
    back: Option<(u8, i8)>,
    thr: f32,
    low_since: Option<u64>,
    /// No timed release (tripped again within OVL_RETRIP_MS of one).
    sticky: bool,
}

/// Mean interval: first sample taken as is, then an EMA (1/4).
fn ema_ms(acc: &mut f32, last: &mut Option<u64>, now: u64) {
    if let Some(t) = *last {
        let dt = now.saturating_sub(t) as f32;
        *acc = if *acc == 0.0 { dt } else { *acc + 0.25 * (dt - *acc) };
    }
    *last = Some(now);
}

// AC+DC: what reaches the HY3131 and the board, as the stock does it
// (stock/re/docs/history/acdc-stock-vs-opendm40.md sections 7 and 8.1), one switch per difference
// so they can be bisected on the device (false = the opendm40 fab2b96 way).
//
/// DC phase at the config row's OSR 8192 (R22 = 0x15), and no R22 write
/// while it runs. The stock's 0x17 write is gated by a once-flag that stays
/// set in steady AC+DC, so its DC phase stays at 8192; but an AD1 step (a
/// range change, which opendm40 vets) clears it and the next steady result
/// writes 0x17 once. opendm40 did that too until device check ad97fd7
/// (DBG:ACDC:TRACE): after a range change that lands in a DC phase, the next
/// DC phase's first result is read at its settle deadline, up to a
/// conversion late, so that 0x17 write lands in the middle of the running
/// conversion; the next result came after ~155 ms (not 400) at 52 % of the
/// input on 60 V (40 % on 6 V), the 0x15 write that this step caused gave a
/// second result at the same 52 %, and the two agreed, so `vet_ad1` took it
/// as the DC part (5 of 5 traced hits). No R22 write in AC+DC removes both.
/// false: R22 = 0x17 right after every DC-phase row.
const ACDC_STOCK_OSR: bool = true;

/// Misconnect sentinel, AC V / AC mV: restart AD1's peak hold (ENPKH 0 -> 1
/// in R29) after each harvest. The datasheet says ENPKH = 0 only presets
/// PKHMAX / PKHMIN; whether rewriting R29 disturbs the RMS / LPF blocks on
/// the real chip is device test T9 (false: the hold is never restarted, so
/// A-JACK latches until the row is rewritten - a range or function change).
const PKH_RESTART: bool = true;
/// LIVE? thresholds: ohm AD1 code (0.24 % of 2^23), continuity ohm, diode V.
const LIVE_CODE: i32 = 20_000;
const LIVE_CONT_OHM: f32 = 2.0;
/// Continuity / diode V_GATE (owner 2026-10-26: A-JACK for ~1.5 s while the
/// probes were touched together in continuity, A jack empty): a reading
/// under OL within this long = V-COM closed, no A-JACK (an asserted one
/// drops). The PB1 hits come with the contact (INFERRED: the source's
/// current step on the shared COM; not traced). The case A-JACK is for, the
/// leads in A / COM, leaves V-COM open: OL. The hold covers a contact that
/// bounces open (an OL reading while PB1 still hits).
const CLOSED_HOLD_MS: u64 = 1500;
/// ... and an OL reading counts as "open" only from this long after the hit
/// run began: a conversion that ends just after the contact (OSR_SLOW: 400
/// ms long once the reading stood still) still reads OL (emulator senttest
/// cont-bounce). Cost: A-JACK for a current in A 0.6-0.9 s after its onset
/// there (was 0.16-0.36 s; emulator).
const CLOSED_VGATE_LAG_MS: u16 = 450;
const LIVE_DIODE_V: f32 = 0.05;
/// FUN_08012c30 pulses the PA latching relay (10 ms) on every call, i.e. on
/// every phase switch, between the R26/R34/R36 zeroing and the 22-byte row.
/// false: only when the PA state changes (never inside V AC+DC).
const ACDC_RELAY_PULSE: bool = true;
/// FUN_08013734 runs the frequency counter (FUN_08013450, restart every
/// 350 ms: R20 = 0xf0, CTA, R20 = 0xf2) in AC+DC too: on every poll, also
/// during the settle, in the ACV / DCV / DCmV / DCA phases, and after every
/// result in the ACA phase (never in the ACmV phase).
const ACDC_FREQ_RESTART: bool = true;

/// AC+DC diagnostic ring: AC phases kept (`acdc_diag`).
const ACDC_DIAG_N: usize = 4;

// AC+DC (method A) and AUTO coupling after a range or unit change (manual or
// autorange): the AC-coupled AD2 node has to recharge to the new divider
// tap's DC level, and while it does its step reads as AC. Device check
// 540e056 (1 V DC): 6 -> 60 V gave an AC part of 0.35 V (1.06 V from the
// range page) for ~2-4 s, then a tail 18 -> 1 mV over ~10 s, READ? up to
// +6 %; 60 -> 6 V 0.15 V for ~2 s. The emulator's node (tau 0.3 s, charged
// in the AC phases only) shows 5.3 V for the first AC phase. The stock does
// nothing about it (OL + 600 ms, stock/re/docs/history/acdc-stock-vs-opendm40.md 2). opendm40
// discards the AC results until the transient is over (`ac_settle_step`):
// it only adds to the RMS and decays result by result (device: a few % per
// 100 ms result), while a real AC part stays, so the AC part is settled
// once ACS_FLAT_N results in a row moved by less than ACS_STEP each
// (`acs_flat`), or one is below ACS_FLOOR of the range's full scale, or
// ACS_MAX_MS after the change at the latest.
// Meanwhile AC+DC gives no reading (like the entry: no value before both
// parts are measured); AUTO keeps showing its part with the AC part held
// and does not re-decide.
//
// "Flat" (device decaf60: a 1 % step let the 600 -> 60 V tail of a 40 Hz
// square through, +0.55 / +0.24 % for 1.7 s): a result that fell by at
// most ACS_STEP (0.1 %) of itself since the previous one (or rose by at most
// that: `acs_flat`),
// and when the two falls before it in the same AC phase (results
// ACS_NEAR_MS apart at most) shrink as a decay does (ratio q < 1), the
// rest of that decay, d q / (1 - q), at most ACS_REM (0.05 %) of the
// result. The device's tail fell 0.6 % per 100 ms result there (node time
// constant ~0.27 s), so the first flat pair came on the next AC phase:
// 4.7678 V for 4.768 V. ACS_MAX_MS ends it anyway, also in a DC phase
// (`ac_settle_cap`: the last result held is the AC part), so the gap to
// the first reading stays below 6 s.
//
// The same settle after an input step (device decaf60: a 0.5-0.8 V DC step
// made the AC part read up to 3.4 V for ~1 s, AC+DC autorange went 6 -> 60
// V and back after 6 s): a DC part that moved by more than ACS_DC_STEP of
// the range between two DC results, or an AC result above ACS_JUMP x the
// AC part + ACS_JUMP_FLOOR of the range. AC+DC keeps its readings then,
// with the AC part held (the input changed, not the meter), and no range
// moves on the discarded results.
const ACS_STEP: f32 = 0.001;
const ACS_REM: f32 = 5e-4;
const ACS_NEAR_MS: u64 = 300;
const ACS_FLAT_N: u8 = 2;
const ACS_FLOOR: f32 = 5e-4;
const ACS_MAX_MS: u64 = 5000;
const ACS_DC_STEP: f32 = 0.005;
const ACS_JUMP: f32 = 1.5;
const ACS_JUMP_FLOOR: f32 = 0.005;

// AC+DC (method A) / AUTO step down: only in the DC phase, once its results
// asked for it for ACDC_DOWN_MS in a row (`acdc_down`; the AC phase's
// magnitude uses the last DC part, which may be one result of a transient).
// Device check f6c6e05 / ad97fd7: the calibrator's level change dips to
// 2-4 V for ~0.2 s, and one DC result in the dip stepped 60 -> 6 V on a
// 7.0 -> 6.3 V change (then back: 6.3 V is over range on 6 V, no reading
// for ~4 s). A step down now waits for the next DC phase (~1 s later);
// steps up are as before (at once).
const ACDC_DOWN_MS: u64 = 400;

// DC conversions after a range change (DC V / mV / A, the DC phase of
// AC+DC method A; `vet_ad1`). Device decaf60: VOLT:RANG:AUTO ON from 600 V
// steps down twice; the second row (6 V) goes out at the same R22 (OSR
// 8192) as the first, so AD1 is not restarted and its decimation filter
// still holds samples of the 60 V tap: one reading of 0.767-0.790 V for
// 1 V in 5 of 35 tries (one step from 60 V: the row changes R22 from 0x17,
// AD1 restarts, 0 of 10). An R22 change in the middle of a conversion
// (the same range set again, device 540e056: 25-51 %) and the AC+DC DC
// part of 53 % after a range-page change (decaf60) look the same. So the
// first VET_N (AC+DC: VET_N_ACDC, through the second DC phase: the first one
// after a set keeps the AC phase's count, up to 4) conversions on a new range
// count only when each agrees with the one before it within VET_DIV (0.5 %)
// of it or VET_FLOOR codes (~0.1 % of full scale); a conversion that does
// not is held: no reading, no step down (an overload still steps up: a
// mixed-in old tap can only read low on a step down), not in the averaging window,
// not the AC+DC DC part. After VET_HELD_MAX held ones the next counts
// anyway (a moving input). Costs one conversion (100 ms) per range step.
const VET_N: u8 = 2;
const VET_N_ACDC: u8 = 8;
const VET_HELD_MAX: u8 = 4;
const VET_DIV: i32 = 200;
const VET_FLOOR: i32 = 4000;

// Conversions right after a function change read wrong on the device
// (v0.1-pre1 / trig-pinch, 2026-10-24, device-check-2026-10-21.md; the
// mechanism is unknown):
// - the entry's first conversion: DC A -> DC V 6 V at MED / SLOW read
//   0.90-2.13 V for 1 V (5 of 8; the next one, 10 ms later, was right),
//   the open DC mA jack from DC V 6 V read +-44..56 mA or over range, and
//   OVERLOAD then moved CONF:CURR:DC 0.06 to the 10 A range (5 of 10). The
//   switch-latency.md proposal 5 shortcut took that conversion unvetted; it
//   is gone (every entry is vetted), and OVER_TWICE: a held conversion steps
//   up / trips OVERLOAD only as the second over-range one in a row on the
//   row (plain DC; one conversion later);
// - the two conversions after an R22 change made within ~1 s of the row
//   write read ~32-40 % of the input, and agree with each other: DC V
//   entered from AC V / ohm at MED / SLOW (`osr`'s 0x17 at ~0.4 s: 0.376 /
//   0.405 V for 1 V, 10 of 16), RES entered on 390 / 100 ohm / open (the
//   in-range OSR: 125.9 / 30.0 / 57.3 ohm, 134 kohm for 420 kohm, final in
//   amber, 6 of 12; the fuse check on an open input decided FAIL,279-286
//   ohm on such a pair after its 0x13 write, 9 of 10). The same R22 steps later in a function (an input step
//   at MED / SLOW) gave none. R22_DROP: such an R22 change within
//   R22_DROP_WIN_MS of the row write, and a row write that changes the R22
//   the chip ran (RES at SLOW -> DC V read OL, then 0.40 V twice), drop the
//   next R22_DROP_N conversions.
//   The HY3131 datasheet (DS-HY3131-V10 13.1) does not explain the effect:
//   it gives AD1 as a sinc^2 comb ("Comb Filter^2"; AD2 / AD3: ^3) whose
//   chopped modes (AD1CHOP 1x: 0x13 / 0x15 / 0x17) swap the input every OSR
//   period and halve the rate, and says nothing about an OSR change in a
//   running conversion. A sinc^2 restart would give one transitional result,
//   not two at ~32-40 %, so N is not derived from it (it stays 2, the device
//   count).
// - R22_LATE (`r22_early`): the step to the slow OSR (0x17) of MED / SLOW
//   waits until R22_DROP_WIN_MS after the row write, so it no longer drops two
//   400 ms conversions (CONF -> READ? DC V at MED: 1.5-1.8 s on 25b6ec3). Until
//   then the readings come at OSR_EARLY (100 ms, unaveraged); ohm's in-range
//   OSR is OSR_EARLY in the window (two 100 ms conversions dropped), the steady
//   one after it. That a step after the window is clean is INFERRED from the
//   device's input steps later in a function (osrstep.py, v0.1-pre1).
const OVER_TWICE: bool = true;
const R22_DROP_N: u8 = 2;
const R22_DROP_WIN_MS: u64 = 2000;

// Plain AC A after a row write (entry, range or shunt step): the RMS block
// carries the switch step for ~1 s on the device (v0.1-pre1: 10 A -> 60 mA,
// open jack, 6 of 6 first readings 28.7-59.5 mA, in amber and to FETCh?,
// then 1 / 100 per result down to ~1e-6 A). A result is used once it agrees
// with the one before on the row within ACA_VET_REL of it plus ACA_VET_FS of
// the range (a decaying step does not: it falls ~100x per result); until
// then it is provisional (grey). ACA_VET_MAX_MS after the row write a result
// is used anyway (a noisy real signal).
const ACA_VET: bool = true;
const ACA_VET_REL: f32 = 0.05;
const ACA_VET_FS: f32 = 0.002;
const ACA_VET_MAX_MS: u64 = 2000;
// Plain AC V after a range step: OP1's gain changes (6 / 60 V share a tap),
// so its output's DC steps and the coupling into PB4 (tau 0.34 s,
// docs/hy3131-frontend-2026-10-26.md 2) carries the step to AD2, whose RMS
// block sees it: device 0.2.1, the 0 / 9.5 V 50 / 20 Hz square, LPF 1.33,
// 0.99, 0.74, 0.55 ... V over the first results after 60 -> 6 V with RMS =
// sqrt(AC^2 + LPF^2) within ~0.1 V (first finals +3.6..+4.5 %), -25 ... V
// after 6 -> 60 V (21-26 V for 4.84 V). A result is provisional (grey, no
// range move down) while |LPF| > ACV_DC_K x the RMS + ACV_DC_FS x the range
// (its share of the RMS then < 0.15 %), at most ACA_VET_MAX_MS.
const ACV_DC_K: f32 = 0.05;
const ACV_DC_FS: f32 = 0.005;

/// Ohm entry (switch-latency.md proposal 2): the stock's button entry writes
/// no settle deadline; its `now + 2500` at case 10 (app_decompile.c:16135)
/// is S+0x70, the end of the window in which the range steps down one at a
/// time (OHM_SINGLE_MS, `poll_ohm`), so it hunts down from 60 Mohm one range
/// per ~150 ms from the start (emulator: 4.7 kohm at 1.15 s). opendm40 entered
/// with a 2500 ms deadline instead: no conversion for 2.5 s, and the single
/// step window ended with it (3.1 s emulator, 2.7 s device). The entry
/// now waits as a range write does.
const OHM_ENTRY_MS: u64 = 150;

/// V / A entry by a function button or SCPI / BT `select` (switch-latency.md
/// proposal 3): the stock's button entry writes no deadline either; its DMM
/// screen polls at the change and 300 ms later (FUN_0803cdd8), so its first
/// value comes after ~300 ms plus one conversion. The 450 / 650 ms of its
/// S+0x40 table are its in-function row writes (autorange unit changes,
/// AC+DC phases: unchanged here, as is the AC+DC / AUTO entry's first DC
/// phase in `set_sub`; its plain DC / AC entry is a button entry too). The
/// relays switch inside write_config (10 ms pulse).
const ENTRY_MS: u64 = 300;

/// Manual V range change (MF page, SCPI `<f>:RANGe`, `set_range`): the
/// stock's range-write deadline (0xfa); the first conversion is still vetted.
const RANGE_MS: u64 = 250;
/// Ohm entry: single steps down only this long (the stock's window was
/// 2500 ms, against the leads' / input capacitance charging on the first
/// conversions). Owner 2026-11-21 (faster autorange): only the entry's
/// first conversion, the one most likely charging; after it the step size
/// follows the reading. A range that is too low reads OL and goes back up
/// to the one it came from (`ohm_down_r`), and the vet (OHM_VET_*) keeps
/// unsettled conversions provisional.
const OHM_SINGLE_MS: u64 = 500;

/// Ohm vet (device 6bc494a new bug 1): after every ohm row write (the
/// entry, each autorange step, a manual range) a conversion is final only
/// when the one before it on the same row agrees with it within
/// OHM_VET_REL plus OHM_VET_CNT counts of the range (60 000 counts; two OL
/// agree); until then it is provisional (grey, `Reading::prov`: no SCPI,
/// BT, statistics or limits). The device showed 8.8 / 7.1 / 12 Mohm on the
/// high ranges and 219 / 126 / 57 / 30 ohm on the right one, in amber and
/// to FETCh? / READ?, before 390 / 100 ohm (input / source settling after
/// a range step). Once a row is vetted its conversions stay final.
const OHM_VET_REL: f32 = 0.001;
const OHM_VET_CNT: f32 = 8.0;
/// ... and a row whose conversions never agree that closely (noise above
/// 0.1 %, e.g. a high range at FAST, a source on the jacks) is not grey
/// forever: a conversion OHM_VET_MAX_MS or more after the row write is
/// final whatever the one before (as VET_HELD_MAX for V / A; a time, not a
/// count, so FAST's 100 ms conversions get as long as MED's 400 ms ones to
/// settle: 1.5 s is 15 / 4 conversions).
const OHM_VET_MAX_MS: u64 = 1500;

/// Ohm ranges that disagree (device 1a11eda, the calibrator's disabled
/// output: 6 Mohm read 0.104 Mohm, 600 kohm OL, and AUTO stepped between
/// them for good). A step down puts the input on a range with ten times
/// the test current (docs/data/short.csv: 0.215 uA on 6 Mohm, 2.17 uA on
/// 600 kohm); an input that is not a resistor (INFERRED here: a path that
/// takes at most ~0.2 uA, e.g. a leakage / bias current of a source's
/// output stage; emulator `isink:`) reads in range at the small current
/// and OL at the larger one. So: an OL on a row reached by a step down,
/// before any in-range conversion of it, that the next conversion confirms
/// (the vet: two OL agree), steps back to the range it came from, and that
/// range then stays (no step down) while it reads within OHM_BAND of the
/// value it stepped down on. A real change of the input (outside the band,
/// OL) and any other row write (function, manual range, AUTO key) end it.
const OHM_BAND: f32 = 2.0;

// AUTO coupling (sub-mode 3, TODO "Auto AC/DC"; stock/re/docs/history/acdc-stock-vs-opendm40.md
// section 11). The AC+DC alternation measures both parts; AUTO shows one of
// them: the AC part's RMS when it dominates the DC part, else the DC part.
//   to AC: AC > AUTO_TO_AC x |DC| and AC > the range's floor (on)
//   to DC: AC < AUTO_TO_DC x |DC| or  AC < the range's floor (off)
// In between nothing changes (hysteresis: a factor 2 band around AC ~ |DC|;
// a half-wave rectified sine, AC / DC = 1.21, stays on whatever it showed).
// The floor is a fraction of the range's full scale (`lim`): V 1 % on /
// 0.5 % off, A 3 % / 2 % (the uA path's RMS floor is ~1.5 %, acdc doc 6b),
// so open leads / no current read DC. Hum on open 10 Mohm V leads is a real
// AC signal and reads as AC above the floor (no LoZ here, feature HW-6).
// Evaluated once per AC+DC cycle (~1.9 s, at the end of the AC phase, both
// parts fresh); a change needs AUTO_VOTES cycles in a row (2: ~2..4 s after
// the signal changed). The first cycle after a reset decides at once (no
// votes): the larger part. It is not taken on a transient, because the
// hysteresis keeps it: the first AC parts after an entry overshoot (A's AC
// phase: +3 % on the 40 Hz square, device ac1e852, which then showed AC
// while C showed DC; +7 % on 33b44bd; up to +52 % in the emulator after the
// up-range; C's ~0.5 % high), and on a tie (that square: AC 4.760, DC
// 4.764 V) the overshoot alone decided. So the first decision waits until
// the AC part has settled on one side: its change since the evaluation
// before, x AUTO_SETTLE_K (an EMA's remaining drift), is less than its
// distance to |DC| (a clear case: the second evaluation, A ~2 s, C ~0.1 s
// later; an AC part below the floor: DC at once). A tie (AC within AUTO_TIE
// of |DC|, where the parts' noise could pick either side: ~0.03 % phase to
// phase in A, C's LPF ripple of a 40 Hz square +-0.3 % in the emulator) and
// one that does not settle within AUTO_TIE_MS are DC. Until then the
// reading shows DC, AC only with no DC part (|DC| below the off floor).
// Either part is fair at a tie; it no longer depends on the transient.
const AUTO_TO_AC: f32 = 1.5;
const AUTO_TO_DC: f32 = 0.75;
const AUTO_FLOOR_V: [f32; 2] = [0.01, 0.005];
const AUTO_FLOOR_A: [f32; 2] = [0.03, 0.02];
const AUTO_VOTES: u8 = 2;
const AUTO_SETTLE_K: f32 = 4.0;
const AUTO_TIE: f32 = 0.01;
const AUTO_TIE_MS: u64 = 4000;

/// The AC settle's "flat" test (ACS_STEP) of result `ac` after `prev` (< 0:
/// none), `d_prev` = the fall before (< 0: unknown), `near` = the two in the
/// same AC phase. A rise is flat only within ACS_STEP too: device check
/// ad97fd7 (DBG:ACDC:TRACE, calibrator 4.0 -> 5.8 V, its level change dips
/// to 2-4 V for ~0.2 s): the AC results of the step rose 0.080 -> 1.166 ->
/// 2.384 V as the RMS window filled, the "rose: flat" rule ended the
/// settle on them, and hypot(2.384, 5.8) moved AC+DC autorange 6 -> 60 V
/// and back 5 s later.
fn acs_flat(prev: f32, d_prev: f32, ac: f32, near: bool) -> bool {
    let d = prev - ac;
    if prev < 0.0 || d.abs() > ACS_STEP * ac {
        return false;
    }
    if near && d > 0.0 && d_prev > 0.0 {
        // still falling, as the result before: what is left of the decay
        let q = d / d_prev;
        return q < 1.0 && d * q <= ACS_REM * ac * (1.0 - q);
    }
    true
}

/// SCPI / persisted function codes of the AUTO coupling (`Dmm::func`), next
/// to 16 / 17 (AC+DC) and pw::FUNC (18).
pub const FUNC_V_AUTO: u8 = 19;
pub const FUNC_A_AUTO: u8 = 20;

/// AC+DC diagnostic: the RMS results of one AC phase (up to 4, the stock V
/// phase length), and when the first one came after the settle deadline.
#[derive(Clone, Copy)]
pub struct AcPhaseDiag {
    /// ms between the settle deadline and the first result.
    pub late_ms: u16,
    /// Results recorded (1..=4).
    pub n: u8,
    /// sqrt(RMS) raw counts (the stock S+0x50).
    pub sq: [u32; 4],
    /// LPF raw (19-bit signed, the stock S+0x4c).
    pub lpf: [i32; 4],
    /// LPF scaled = the DC seen by the AC path (V / mV / A unit of the
    /// phase), the stock S+0x54. Stock, 40 Hz 0..9.63 V PWM at r1: 0.07..0.10
    /// V at the first result; 0.3..0.8 V = the coupling node still settling.
    pub dcp: [f32; 4],
    /// ms since the previous result (first of an AC+DC phase: since the
    /// phase switch, i.e. settle + late_ms).
    pub dt: [u16; 4],
    /// INTF as read before the result, bit 8 set when the frequency counter
    /// was restarted (R20 / CTA writes) since the previous result.
    pub fl: [u16; 4],
}

impl AcPhaseDiag {
    const EMPTY: AcPhaseDiag = AcPhaseDiag { late_ms: 0, n: 0, sq: [0; 4], lpf: [0; 4], dcp: [0.0; 4], dt: [0; 4], fl: [0; 4] };
}

impl Dmm {
    #[inline(never)] // size
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub fn new() -> Self {
        hy::init_pins();
        // Stock rule (docs/model-variants.md): calibration byte 0, clamped to
        // 2; a record the stock would reject is replaced by its defaults
        // (model 0 = DM40A). opendm40 checks the version word only (cal_ok).
        let model = if cal_ok() { Self::model_raw().min(2) } else { 0 };
        Dmm {
            model,
            mode: 1,
            acdc: false,
            phase_n: 0,
            dc_val: 0.0,
            ac_raw: 0.0,
            acdc_seen: 0,
            acdc_known: 0,
            acs_t0: 0,
            acs_prev: -1.0,
            acs_flat: 0,
            acs_tp: 0,
            acs_d: -1.0,
            acs_dc: f32::NAN,
            acs_step: false,
            vet_left: 0,
            vet_held: 0,
            vet_prev: i32::MIN,
            r22_drop: 0,
            row_t: 0,
            over_prev: false,
            aca_vet_t: 0,
            aca_prev: f32::NAN,
            acv_vet: false,
            prov_side: false,
            down_t: 0,
            rd_pending: false,
            cpl_auto: false,
            auto_ac: false,
            auto_n: 0,
            auto_votes: 0,
            auto_t0: 0,
            auto_prev: 0.0,
            auto_total_si: 0.0,
            range: 0,
            manual: false,
            // UF-21: AUTO+ (V first, up-only) by default; the stock default
            // AUTO (3) steps down to the mV ranges.
            v_auto: 1,
            a_auto: 3,
            ohm_var: 0,
            sub_mem: 0,
            deadline: 0,
            entry: 0,
            mv_clip: 0.0,
            jwin: 0,
            closed_t: 0,
            r25: 0,
            prev_ad1: 0,
            r22: 0,
            ohm_settled: false,
            ohm_prev: f32::NAN,
            ohm_ok: false,
            ohm_agreed: false,
            ohm_down_r: -1,
            ohm_down_k: 0.0,
            ohm_blk_r: -1,
            ohm_blk_k: 0.0,
            ohm_t0: 0,
            ac_seed: true,
            ac_lead: 2,
            mv_dc_drv: false,
            f_ac: 0.0,
            f_lpf: 0.0,
            f_dc: 0.0,
            f_diode: 0.0,
            f_cap: 0.0,
            cap_c: 0.0,
            cap_cnt_up: 0,
            cap_cnt_dn: 0,
            cap_cnt_small: 0,
            cap_idle: 0,
            cap_over: 0,
            cap_cand: 0.0,
            cap_prev_raw: 0.0,
            cap_over_n: 0,
            cap_under: 0,
            cap_inst: [0.0; 3],
            cap_inst_n: 0,
            cap_pair: [None; 2],
            cap_ring: [0.0; CAP_RING],
            cap_ring_up: 0,
            cap_ring_n: 0,
            cap_ratio: [1.0; 2],
            cap_ratio_ok: false,
            cap_dis_t: 0,
            cap_hops: 0,
            cap_agree: 0,
            cap_cls2: false,
            cap_cls_min: 0,
            cap_dvh: [0.0; CAP_DVH],
            cap_dvh_n: 0,
            cap_vext: [0.0; 4],
            cap_vext_n: 0,
            cap_idle_flips: 0,
            cap_swaps: 0,
            cap_dis_pv: 0.0,
            cap_dis_pt: 0,
            cap_dis_c: 0.0,
            cap_grey: 0.0,
            cap_row_new: false,
            cap_pre: false,
            cap_pre_n: 0,
            cap_pre_v: 0.0,
            cap_seg: cap_seg_static(),
            cap_dis_fin: false,
            cap_dis_ls: [0.0; 5],
            cap_seg_ok: false,
            cap_ct_b: 0,
            cap_ct_n: 0,
            cap_disp: None,
            cap_dis_e1: 0.0,
            cap_dis_et: 0,
            cap_dis_on: 0,
            cap_dis_v0: f32::NAN,
            cap_dis_last: 0.0,
            cap_dis_abort: 0,
            cap_pre_done: false,
            cap_dis_low: 0,
            cap_dis_chg: false,
            cap_chg_prev: 0.0,
            cap_stall_v: 0.0,
            cap_stall_t: 0,
            cap_dis_res: false,
            cap_half: [0.0; CAP_HALF_MAX],
            cap_half_up: 0,
            cap_half_n: 0,
            cap_half_prev: 0,
            cap_first_v: 0.0,
            cap_last: CAP_R_MIN,
            cap_dbg: [0.0; 6],
            ramp: CapRamp {
                discharging: false,
                prev_v: 0.0,
                prev_t: 0,
                med: [0.0; 5],
                med_i: 0,
                class: 0,
                buf: [0.0; 35],
                n: 0,
                cmp: None,
                first: true,
            },
            beep_class: 4,
            beep_e: 0,
            beep_next: 0,
            beep_n: 0,
            beep_on: false,
            t_phase: 0,
            t_code_a: 0,
            t_cj: 0.0,
            tc_on: false,
            bar_t: true,
            ts_hv: false,
            ntc_t: f32::NAN,
            ntc_at: 0,
            tc_coef: [0; TC_N],
            tc_t0: 0,
            sh_x: [0.0; 2],
            sh_t: 0,
            ts_ph: 0,
            ts_due: 0,
            ts_regs: [0; TS_REGS.len()],
            freq: Freq { next: 0, src_alt: false, fresh: false, seen: [false; 2], zc: [0; 2], shown: false, last: [0.0; 2], lastd: [0.0; 2], change: [0.0; 2], f_khz: 0.0, duty: 0.0, range: 0, t0: 0, lastn: [0; 2], n: 0, prev: f32::NAN, conf: [false; 2], prov: false, hf_ok: false, hf_t: 0 },
            seq: 0,
            pa_now: None,
            suspended: false,
            wake_at: 0,
            wd_t: 0,
            wd_poll: 0,
            wd_chk: 0,
            chk: [0; 8],
            wd_n: [0; 3],
            t_sensor: 0,
            t_offs: [0; 7],
            t_f: false,
            ntc_user: (10_000.0, 3950.0),
            t_cj_at: 0,
            t_ema: 0.0,
            t_res: 0.0,
            t_votes: 0,
            avg: Avg::new(),
            avg_skip: false,
            avg_n: 0,
            diag: [AcPhaseDiag::EMPTY; ACDC_DIAG_N],
            diag_k: 0,
            diag_on: false,
            diag_t: 0,
            diag_ctr: 0,
            rate: Rate::Medium,
            fast: fastvos::fast_static(),
            t_poll: 0,
            t_rd: None,
            period_ms: 0.0,
            t_conv: None,
            conv_ms: 0.0,
            rd_avg_n: 0,
            sent: Sentinel::new(),
            sent_mode: 255,
            r29: 0,
            r21: (0, 0),
            pk_t: 0,
            pkh_due: 0,
            sent_arm: false,
            ohm_exit_t: None,
            precond_ms: PRECOND_MS,
            a_blind: true,
            ac_over_until: 0,
            live: false,
            ovl: None,
            probe: false,
            probe_settle: false,
            probe_glitch: 0,
            aprot: None,
            ovl_rel_t: None,
            fuse_job: None,
            fuse_res: sentinel::FuseRes::Idle,
            pw: pw::pw_static(),
            #[cfg(feature = "acdc-meth")]
            am: am::am_static(),
            tr: tr::tr_static(),
            burden_show: false,
            ohm_neg: false,
            ohm_null: 0.0,
            null_cells: [0.0; 3],
            null_sel: 0,
            ohm_raw: f32::NAN,
            o6: Ohm600::NEW,
            ocomp: false,
            oc: ocomp::Ocomp::NEW,
        }
    }

    /// 0 DM40A, 1 DM40B, 2 DM40C (identity only: counts are COUNTS_MODEL).
    pub fn model(&self) -> u8 {
        self.model
    }

    /// The calibration model byte as stored (record 0x080C0000 + 0x168).
    pub fn model_raw() -> u8 {
        rec_u32(CAL - SETTINGS) as u8
    }
    /// Function code as seen from outside (= `func()`): the stock mode, or
    /// 16 / 17 in AC+DC. main.rs gates the data logger on this, so LOG:STATe ON
    /// is refused in AC+DC (its HY3131 mode alternates).
    pub fn mode(&self) -> u8 {
        self.func()
    }
    /// The HY3131 mode currently configured (AC+DC: the current phase).
    pub fn hy_mode(&self) -> u8 {
        self.mode
    }
    #[inline(never)] // size
    pub fn range(&self) -> i8 {
        self.cap_disp.unwrap_or(self.range)
    }
    /// The frequency counter's range (60 Hz .. 60 MHz, `freq_range_for`).
    pub fn counter_range(&self) -> u8 {
        self.freq.range
    }
    pub fn button(&self) -> Button {
        if self.pw.on { Button::Power } else { button_of(self.mode) }
    }
    pub fn is_auto(&self) -> bool {
        !self.manual
    }
    pub fn v_auto(&self) -> u8 {
        self.v_auto
    }
    pub fn a_auto(&self) -> u8 {
        self.a_auto
    }
    /// Select the ohm variant (stock m+8: 0 normal, 1 "ON" low current,
    /// the p8set rows; r0 always uses the normal row) and re-enter ohm in
    /// the current range, as the stock's second tap on the ohm button.
    pub fn set_ohm_var(&mut self, clk: &mut Clock, v: u8) {
        self.ohm_var = v & 1;
        // 600 Mohm has its own source: the variant waits for the next range
        // (no row rewrite, no restart of its phases).
        if self.mode == 10 && !is_ohm600(self.mode, self.range) {
            // AUTO on 60 ohm and "ON" chosen: the autorange's floor, 600 ohm.
            let r = self.range.clamp(if self.manual { 0 } else { self.ohm_auto_floor() }, 6);
            self.set(clk, 10, r, 300);
        }
    }

    pub fn ohm_var(&self) -> u8 {
        self.ohm_var
    }

    /// The Resistor Settings page's `sub`: the variant (bit 0), OCOMP on
    /// (bit 1).
    pub fn ohm_sub(&self) -> u8 {
        self.ohm_var | (self.ocomp as u8) << 1
    }

    /// The buttons' last sub-modes (`submem`), for the settings record.
    pub fn sub_mem(&self) -> u8 {
        self.sub_mem
    }
    /// Restore the buttons' last sub-modes (`submem`; the function in
    /// force is not changed) and the ohm test current (0 / 1).
    pub fn set_sub_mem(&mut self, mem: u8, ohm: u8) {
        self.sub_mem = mem & 0x3F;
        if ohm <= 1 {
            self.ohm_var = ohm;
        }
    }
    /// Note the function in force as its button's last sub-mode (a button,
    /// SCPI, Bluetooth or the range page chose it). Not in the power meter.
    fn note_sub(&mut self) {
        if !self.pw.on {
            self.sub_mem = submem::note(self.sub_mem, self.mode, self.sub());
        }
    }
    fn factor(&self) -> f32 {
        FACTOR[COUNTS_MODEL as usize]
    }
    fn over(&self) -> f32 {
        OVER[COUNTS_MODEL as usize]
    }

    /// AC+DC phase switch: the other HY3131 mode of the same quantity, values
    /// kept (stock FUN_08012c30 without the m+5 change).
    fn switch_phase(&mut self, clk: &mut Clock, mode: u8, range: i8, settle: u64) {
        let old = (self.mode, self.range);
        self.mode = mode;
        self.range = range;
        self.write_config(clk);
        self.deadline = clk.now_ms() + settle;
        self.ac_settle_start(clk.now_ms(), old);
        self.vet_start(old);
        self.tr_ev(clk.now_ms(), tr::K_PHASE, (old.0 as i32) << 8 | old.1 as u8 as i32, settle as f32, 0);
    }

    /// The new function's frame before its first reading (switch-latency.md
    /// proposal 1): the unit, decimals and glyph the first reading will have
    /// at the present range, the value NaN (drawn as dimmed dashes, never a
    /// false 0.0000). None in the power meter (its own pending page).
    pub fn placeholder(&self) -> Option<Reading> {
        if self.pw.on {
            return None;
        }
        let r = self.range.max(0) as u8;
        let m = if self.acdc { dc_mode_of(self.mode) } else { self.shown_mode() };
        let (dec, unit) = match m {
            0 | 1 => (4 - r.min(3), "V"),
            2 | 3 => (3 - r.min(1), "mV"),
            4 | 7 => (4 - r.min(1), "A"),
            5 | 8 => (3 - r.min(1), "mA"),
            6 | 9 => (2 - r.min(1), "\u{b5}A"),
            10 if r == OHMNS as u8 => (2, "nS"),
            10 if r == OHM600 as u8 => (1, "M\u{3a9}"),
            10 => match r {
                0 | 1 => (3 - r, "\u{3a9}"),
                2..=4 => (6 - r, "k\u{3a9}"),
                _ => (9 - r.min(6), "M\u{3a9}"),
            },
            11 => (2, "\u{3a9}"),
            12 => (4, "V"),
            13 => match r {
                0..=2 => (3 - r, "nF"),
                3..=5 => ((6 - r).min(3), "\u{b5}F"),
                _ => (0, "\u{b5}F"),
            },
            14 => {
                let v = freq_val(0.0, self.freq.range, false);
                (v.dec, v.unit)
            }
            _ => (1, self.t_disp(0.0).1),
        };
        let mut rd = self.reading(Val::new(f32::NAN, dec, unit), f32::NAN);
        if self.acdc || self.cpl_auto {
            // AC+DC / AUTO: the AC and DC part rows with their tags, dashes.
            rd.aux1 = Some(Val::new(f32::NAN, dec, unit));
            rd.aux2 = rd.aux1;
        }
        rd.mode = m;
        rd.auto = !self.manual;
        rd.auto_plus = (self.button() == Button::Volt && self.v_auto == 1) || (self.button() == Button::Amp && self.a_auto == 1);
        rd.cpl_auto = self.cpl_auto;
        rd.acdc = self.acdc && !self.cpl_auto;
        rd.prov = true;
        Some(rd)
    }

    /// Time of the last function / unit change (`set`), ms (main.rs AUTO_WAIT_MS).
    pub fn entry_ms(&self) -> u64 {
        self.entry
    }

    /// AUTO coupling (sub-mode 3) in force.
    pub fn cpl_auto(&self) -> bool {
        self.cpl_auto && !self.pw.on
    }

    /// Poll the converter (every ~10 ms). Returns a reading when one is ready.
    pub fn poll(&mut self, clk: &mut Clock) -> Option<Reading> {
        let now = clk.now_ms();
        if self.suspended || self.watchdog(clk, now) {
            return None;
        }
        hy::beeper_sync(); // a volume change while in continuity
        self.diode_beep(now);
        // AC+DC: the stock runs the frequency counter at the top of the ACV /
        // DCV / DCmV / DCA cases, before its settle check (ACDC_FREQ_RESTART;
        // the ACA phase does it after each result, see poll_ac).
        if ACDC_FREQ_RESTART && self.acdc && matches!(self.mode, 0 | 1 | 3 | 7..=9) {
            let src = self.acdc_src();
            self.freq_secondary(now, src);
        }
        let cmp = matches!(self.sent.kind, Kind::CmpA | Kind::CmpV);
        if self.sent.bridge && self.sent.kind == Kind::PeakV {
            // AC+DC A's AC phase: the DC phase's V-JACK? run asserts on time
            // and holds (settle / blanks: no peak window), sentinel `tick`.
            self.sent.tick(now);
        }
        // A-jack protection (doc 4.8): also through the settles (the
        // temperature phases), so the probe windows keep their 100 ms.
        if !self.pw.on && (self.probe || self.sent.kind == Kind::CmpA) {
            self.aprot_poll(clk, now);
        }
        if self.mode == 11 && self.jwin == 0 && !self.pw.on && !hy::streaming() && !self.sent.blanked(now) {
            // The continuity beeper's comparator: CTSTA bit 6 (ACPO) is
            // the latch whose buffered copy CMPO drives the CMP pin
            // (datasheet, comparator section), also while ENPCMPO is off
            // (volume 0 %, `mute`). Every poll (5 ms), also through the
            // entry settle (the beeper sounds from the row write on; not
            // in the relay pulse's blank): `beeping`.
            self.beep_on = hy::read1(0x14) & 0x40 != 0;
        }
        if now < self.deadline {
            // AC+DC: the comparator watches through the phase settles too
            // (600..900 ms each; A-JACK clears 1 s after the last hit).
            // (not before sentinel::BLANK_ROW_MS: the relay pulse, Sentinel::blank)
            if cmp && self.acdc && !self.suspended {
                self.sent.sample_cmp(now, hy::read1(0x14));
            }
            // AC+DC: the peak hold restarts at the blank's end, not the
            // settle's (`sent_rearm`): it bridges the phase settle as before.
            if self.sent_arm && self.acdc && !self.suspended && !self.sent.blanked(now) {
                self.sent_rearm(now);
            }
            return None;
        }
        if self.sent_arm {
            self.sent_rearm(now);
        }
        self.t_poll = now;
        self.avg_n = 0;
        // With the NTC: no sensor read (the NTC serves the status bar and
        // the correction).
        if (self.ts_ph != 0 || (now >= self.ts_due && (self.bar_t || self.tc_on) && self.ntc(now).is_none())) && self.ts_step(now) {
            return None;
        }
        if cmp {
            // One byte (CTSTA): CMPHO / CMPLO of the comparator on PB1 /
            // the V tap, on every poll so an AC current is caught whatever
            // the poll rhythm (OR over 100 ms windows).
            if self.sent.sample_cmp(now, hy::read1(0x14)) && self.sent.alt {
                // AC? alternation: the next window's node; the first CTSTA
                // after the switch is dropped (a bit of the other node).
                hy::write(0x20, &[if self.sent.alt_v { sentinel::R20_SENSE } else { sentinel::R20_PB1 }]);
                if self.r21.0 != self.r21.1 {
                    hy::write(0x21, &[if self.sent.alt_v { self.r21.1 } else { self.r21.0 }]);
                }
                let _ = hy::read1(0x14);
            }
        }
        if self.pkh_due != 0 && now >= self.pkh_due {
            self.pkh_due = 0;
            hy::write(0x29, &[self.r29]);
        }
        let jw = self.sent.jchk
            && self.sent.kind == Kind::Ad2A
            && (self.jwin != 0 || self.sent.jack_due(now))
            && self.cont_jack(now);
        if self.sent.neg && !self.probe && !self.pw.on && now.saturating_sub(self.pk_t) >= sentinel::WIN_MS {
            // The negative leg (sentinel NEGATIVE LEG): the AD2 hold on PB1
            // every window, restarted as the AD2 kinds' is.
            self.pk_t = now;
            let mut b = [0u8; 6];
            hy::read(0x0E, &mut b);
            self.sent.neg_peak(now, hy::s24(&b[0..3]), hy::s24(&b[3..6]));
            hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
            hy::write(0x29, &[self.r29]);
        }
        if !jw && self.peak_in_poll() && now.saturating_sub(self.pk_t) >= sentinel::WIN_MS {
            // Frequency / the AD2 kinds: no AC result to bring PKHMIN /
            // PKHMAX along; read them (6 bytes) every window and restart
            // the hold as poll_ac does.
            self.pk_t = now;
            let mut b = [0u8; 6];
            hy::read(0x0E, &mut b);
            self.sent.sample_peak(now, hy::s24(&b[0..3]), hy::s24(&b[3..6]));
            if PKH_RESTART {
                hy::write(0x29, &[self.r29 & !sentinel::R29_ENPKH]);
                hy::write(0x29, &[self.r29]);
            }
        }
        if self.pw.on {
            self.pw_service(clk);
        }
        let r = if self.pw.on { self.poll_power(clk, now) } else { None };
        let r = if self.pw.on { r } else { match self.mode {
            10 | 12 if src::active() => self.poll_src(now),
            0 | 4..=6 if self.am_on() => self.poll_am(clk, now),
            0 | 2 | 4..=6 => self.poll_ac(clk, now),
            1 | 3 => self.poll_dcv(clk),
            7..=9 => self.poll_dca(clk),
            10 if is_ohm600(self.mode, self.range) => self.poll_ohm600(clk),
            10 => self.poll_ohm(clk, now),
            11 => self.poll_cont(),
            12 => self.poll_diode(now),
            13 => self.poll_cap(clk, now),
            14 => self.poll_freq_mode(now),
            _ if self.t_sensor != 0 => self.poll_rtd(clk, now),
            _ => self.poll_temp(now),
        } };
        // G7 (AUTO deciding): a measured value as before, so the sentinel /
        // OVERLOAD release / watchdog below still see it; only its output
        // is provisional.
        let g7 = core::mem::take(&mut self.prov_side);
        if let Some(p) = r.filter(|p| p.prov && !g7) {
            // Provisional (`Reading::prov`): drawn only; no sentinel, no
            // watchdog, no seq, READ? / FETCh? keep waiting (rd_pending).
            if self.fuse_job.is_some() {
                self.fuse_step(clk, now, None);
            }
            return Some(self.prov_out(p, now));
        }
        if let Some(rd) = &r {
            // AUTO coupling: the checks below look at the whole signal (the
            // shown part may be the small one of the two).
            let si_abs = if self.cpl_auto && !self.pw.on { self.auto_total_si } else { rd.si.abs() };
            self.wd_t = now;
            ema_ms(&mut self.period_ms, &mut self.t_rd, now);
            self.rd_avg_n = self.avg_n;
            match self.mode {
                4..=9 if self.sent.kind.family() == 2 && !self.pw.on => {
                    // V-JACK? precondition: |I| < 0.5 % of the range (AC A, AC+DC:
                    // 5 %, above the RMS floor of the uA path: ~8.7 uA = 1.5 %
                    // of 600 uA on the device, acdc doc 6b).
                    let fs = sentinel::current_fs(sentinel::shunt_of(self.mode).unwrap_or(0), self.range.max(0) as u8);
                    let k = if self.mode <= 6 || self.acdc { sentinel::AC_FLOOR_FRAC } else { 0.005 };
                    self.sent.current_small(now, !rd.main.ol && si_abs < k * fs);
                }
                10..=12 if !self.acdc && self.fuse_job.is_none() => {
                    self.v_side_ohm(now, rd.main.ol);
                    self.sent.live_reading(now, self.live)
                }
                _ => {}
            }
            if matches!(self.mode, 4..=9) && !self.pw.on {
                // FUSE? hint: an A function at zero (doc 4.3).
                let fs = sentinel::current_fs(sentinel::shunt_of(self.mode).unwrap_or(0), self.range.max(0) as u8);
                let k = if self.mode <= 6 || self.acdc { sentinel::AC_FLOOR_FRAC } else { sentinel::FUSE_FRAC };
                self.sent.fuse_reading(now, !rd.main.ol && si_abs < k * fs);
            }
            if self.ovl.is_some() {
                let (i, ol) = match &rd.power {
                    Some(pv) => (pv.i, pv.i_ol),
                    None => (si_abs, rd.main.ol),
                };
                self.ovl_release(clk, now, i, ol);
            }
        }
        if self.fuse_job.is_some() {
            self.fuse_step(clk, now, r.as_ref());
        }
        r.map(|mut r| {
            if r.prov {
                return self.prov_out(r, now);
            }
            self.rd_pending = false;
            self.seq = self.seq.wrapping_add(1);
            r.seq = self.seq;
            r.auto = !self.manual;
            r.auto_plus = (self.button() == Button::Volt && self.v_auto == 1)
                || (self.button() == Button::Amp && self.a_auto == 1 && !self.pw.on);
            r.cpl_auto = self.cpl_auto && !self.pw.on;
            r.acdc = self.acdc && !r.cpl_auto;
            r.avg_n = self.avg_n;
            // OVERLOAD: red for its first seconds, then amber "10A".
            r.alert = self.sent.shown(clk.now_ms());
            // 30 V and more (or OL): no sensor read until it is gone.
            self.ts_hv = r.main.ol || (matches!(r.mode, 1 | 3) && !(r.si.abs() < 30.0));
            if self.tc_on {
                self.tc_apply(&mut r, now);
            }
            r
        })
    }

    /// A provisional reading (`Reading::prov`) as `poll` hands it out: the
    /// range / coupling labels and the alert of a settled one.
    fn prov_out(&self, mut r: Reading, now: u64) -> Reading {
        r.auto = !self.manual;
        r.auto_plus = (self.button() == Button::Volt && self.v_auto == 1) || (self.button() == Button::Amp && self.a_auto == 1);
        r.cpl_auto = self.cpl_auto;
        r.acdc = self.acdc && !self.cpl_auto;
        r.alert = self.sent.shown(now);
        r
    }

    /// V_GATE of the ohm-network rows per reading: ohm by the LIVE? sign;
    /// continuity / diode: a reading under OL (`ol` false) within
    /// CLOSED_HOLD_MS = V-COM closed (the probes touch, a part), while
    /// A-JACK's case (the leads in A / COM) leaves V-COM open: OL.
    #[inline(never)]
    fn v_side_ohm(&mut self, now: u64, ol: bool) {
        let drv = if self.mode == 10 {
            // (the jack check's BOTH: sentinel `own`)
            self.sent.vin_t = if ol { 0 } else { now.max(1) };
            self.live
        } else {
            if !ol {
                self.closed_t = now.max(1);
            }
            self.closed_t != 0 && now.saturating_sub(self.closed_t) < CLOSED_HOLD_MS
        };
        self.sent.v_side(now, drv);
    }

    #[inline(never)] // size
    fn reading(&self, main: Val, si: f32) -> Reading {
        Reading {
            mode: self.mode,
            // (A manual capacitance range measured on a lower row: the
            // range chosen, for the status bar and the MF page.)
            range: self.cap_disp.unwrap_or(self.range),
            main,
            aux1: None,
            aux2: None,
            si,
            auto: true,
            auto_plus: false,
            acdc: false,
            cpl_auto: false,
            seq: 0,
            avg_n: 0,
            alert: Alert::None,
            power: None,
            prov: false,
        }
    }

    fn ad1(&mut self) -> Option<i32> {
        if hy::read1(hy::R_INTF) & hy::INTF_AD1 == 0 {
            return None;
        }
        let mut b = [0u8; 3];
        hy::read(hy::R_AD1, &mut b);
        ema_ms(&mut self.conv_ms, &mut self.t_conv, self.t_poll);
        Some(hy::s24(&b))
    }

    /// AD1 OSR switching of continuity: stable -> 0x17 (32768, written
    /// once), else `fast`.
    fn osr(&mut self, ad1: i32, thr: i32, fast: u8) {
        let was = self.r22;
        if (ad1 - self.prev_ad1).abs() <= thr {
            // Not within R22_DROP_WIN_MS of the row write (R22_LATE): the
            // fast OSR goes on until then, no conversions dropped.
            if self.r22 != OSR_SLOW && !self.r22_early() {
                hy::write(0x22, &[OSR_SLOW]);
                self.r22 = OSR_SLOW;
                self.avg_skip = true;
            }
        } else {
            hy::write(0x22, &[fast]);
            self.r22 = fast;
        }
        if self.r22 != was {
            self.r22_dropping();
        }
        self.prev_ad1 = ad1;
    }

    /// An R22 write of `osr` / `poll_ohm` that changed the OSR: within
    /// R22_DROP_WIN_MS of the row write, drop the next R22_DROP_N
    /// conversions.
    #[inline(never)] // size
    fn r22_dropping(&mut self) {
        if R22_DROP_N != 0 && self.r22_early() {
            self.r22_drop = R22_DROP_N;
        }
    }

    /// Within R22_DROP_WIN_MS of the row write: an R22 change now would
    /// cost R22_DROP_N conversions (R22_LATE).
    #[inline(never)] // size
    fn r22_early(&self) -> bool {
        self.t_poll < self.row_t + R22_DROP_WIN_MS
    }

    /// A conversion to drop (`r22_dropping`): true = drop it.
    fn r22_drop_one(&mut self) -> bool {
        if self.r22_drop == 0 {
            return false;
        }
        self.r22_drop -= 1;
        // (as a FAST refresh's drop, `fast_code`: no interval across it)
        self.t_rd = None;
        true
    }

    /// An over-range DC conversion may step a range up / trip OVERLOAD:
    /// a vetted one, or the second over-range one in a row on the row (a
    /// held one alone can be the bad first conversion after a row write,
    /// OVER_TWICE). AC+DC as before (every conversion).
    #[inline(never)] // size
    fn over_ok(&mut self, over: bool, vet: bool) -> bool {
        let ok = over && (vet || self.over_prev || self.acdc || !OVER_TWICE);
        self.over_prev = over;
        ok
    }

    /// Time (ms) before which `poll` gives no reading: the settle after a
    /// function / range change (SCPI starts its reply timeout from here).
    pub fn deadline(&self) -> u64 {
        // Power meter: the first full P / V / I set takes one phase cycle
        // after the settle.
        // 600 Mohm: its first reading takes two phases (`OHM600_FIRST_MS`).
        if self.pw.on {
            self.deadline + self.pw_cycle().2 as u64
        } else if is_ohm600(self.mode, self.range) {
            self.deadline + OHM600_FIRST_MS
        } else {
            self.deadline
        }
    }
}

/// Format `v` with `dec` decimals into `buf`; returns the text. A value too
/// long for the 16 bytes (sign, 14 digits and the point; e.g. a limit of
/// 1E20 set over SCPI, or infinity) shows as all nines instead of running
/// past the buffer (a panic). A value that rounds to zero has no sign (no
/// "-0.0000", #113).
pub fn format(buf: &mut [u8; 16], v: f32, dec: u8) -> &str {
    let mut scale = 1.0f32;
    for _ in 0..dec {
        scale *= 10.0;
    }
    let max = 10u64.pow(15 - (dec > 0) as u32) - 1;
    let mut n = ((v.abs() * scale + 0.5) as u64).min(max);
    let neg = v < 0.0 && n != 0;
    let mut tmp = [0u8; 16];
    let mut i = 0;
    loop {
        if i == dec as usize && dec > 0 {
            tmp[i] = b'.';
            i += 1;
        }
        tmp[i] = b'0' + (n % 10) as u8;
        i += 1;
        n /= 10;
        if n == 0 && i > dec as usize + (dec > 0) as usize {
            break;
        }
    }
    let mut o = 0;
    if neg {
        buf[o] = b'-';
        o += 1;
    }
    while i > 0 {
        i -= 1;
        buf[o] = tmp[i];
        o += 1;
    }
    core::str::from_utf8(&buf[..o]).unwrap_or("")
}

/// Scale of one raw AD2 code in a stock AC row, for the DMM wave view
/// (scope page, source DMM; docs/dmm-input-scope-feasibility.md 3.3): the
/// DMM's own LPF formula of `poll_ac` (the DC mean of the AD2 stream) with
/// its calibration gain / offset, so the trace and the DMM agree.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ad2Scale {
    /// SI (V or A) of raw code c: c * per_code - offset.
    pub per_code: f32,
    pub offset: f32,
    /// 0 V, 1 A.
    pub amps: bool,
    /// AC-coupled (AC V: PB4 through the coupling capacitor); else DC.
    pub ac: bool,
    /// Full scale of the DMM range (DM40C labels), SI: 6 V, 600 mV, 10 A, ...
    pub full: f32,
    /// `Dmm::set_range` item of this range (`ui::range_items`: 60 mV is 5).
    pub item: u8,
}

/// DC V volts of a raw AD1 code read at DC V tap `k` (0..3 = /10 ..
/// /10000) with the DC V calibration of range k: `poll_dcv`'s formula
/// without the averaging and the small negative-side / r0 corrections
/// (device test 6.5, the DC-coupled V row's self-cal).
pub fn dcv_volts(code: f32, k: usize) -> f32 {
    let k = k.min(3);
    code * K_ACV[k] * (1.25 / 0.9) / AD1_DIV * cal(0x04 + 4 * k as u32, 1.0) - cal(0x14 + 4 * k as u32, 0.0)
}

/// AD2 gain of the DC-coupled V row per DC V range (ad2exp.rs `dcv_row`,
/// feasibility E7) relative to the nominal K * 1.25 / 2^18: device test 6.5
/// (f4c792e, the fit of the READ? reference against the AD2 mean, AGND,
/// OP1's chopper held): r0 +0.84 % (the /100 tap with OP1 x10), r1 +1.79 %,
/// r2 +0.53 %, r3 +0.27 % (r2 / r3 up to 24 V only: +-0.2 / 0.5 %). The
/// fallback of the self-cal's gain (an input below ~5 % of AD2's span).
pub const DCV_AD2_GAIN: [f32; 4] = [1.0084, 1.0179, 1.0053, 1.0027];

/// The DC-coupled V row's one-shot self-cal (ad2exp.rs `dc_enter`):
/// range | 0x100 (valid), per_code and offset (f32 bits) of `Ad2Scale`.
static DC_CAL: [core::sync::atomic::AtomicU32; 3] = [const { core::sync::atomic::AtomicU32::new(0) }; 3];

/// Store (`Some((per_code, offset))`) / clear the self-cal of DC V range `r`.
pub fn set_dc_cal(r: u8, cal: Option<(f32, f32)>) {
    use core::sync::atomic::Ordering::Relaxed;
    let (p, o) = cal.unwrap_or((0.0, 0.0));
    DC_CAL[1].store(p.to_bits(), Relaxed);
    DC_CAL[2].store(o.to_bits(), Relaxed);
    DC_CAL[0].store(if cal.is_some() { 0x100 | r as u32 } else { 0 }, Relaxed);
}

/// The self-cal (per_code, offset) of DC V range `r`, if there is one.
pub fn dc_cal(r: i8) -> Option<(f32, f32)> {
    use core::sync::atomic::Ordering::Relaxed;
    if DC_CAL[0].load(Relaxed) != 0x100 | r.clamp(0, 3) as u32 {
        return None;
    }
    Some((f32::from_bits(DC_CAL[1].load(Relaxed)), f32::from_bits(DC_CAL[2].load(Relaxed))))
}

/// `Ad2Scale` of DMM mode `m` at range `r`: the stock AC rows (0 AC V, 2 AC
/// mV, 4..6 AC A / mA / uA), DC V (1: the DC-coupled V row, nominal gain x
/// DCV_AD2_GAIN, no offset: `Dmm::ad2_scale` takes the self-cal's) and DC mV
/// (3: streamed in the AC mV row, DC-coupled, its LPF calibration); None
/// for every other mode.
pub fn ad2_scale_of(m: u8, r: i8) -> Option<Ad2Scale> {
    let ri = r.max(0) as usize;
    let (s, ci, g, o, si, amps, full, item) = match m {
        1 => {
            let r = ri.min(3);
            return Some(Ad2Scale {
                per_code: K_ACV[r] * 1.25 / 262_144.0 * DCV_AD2_GAIN[r],
                offset: 0.0,
                amps: false,
                ac: false,
                full: [6.0, 60.0, 600.0, 1000.0][r],
                item: r as u8 + 1,
            });
        }
        3 => {
            let r = ri.min(1);
            (1.25 / MV_DIV[r] / 262.144, r, 0x84, 0x8C, 1e-3, false, [0.06, 0.6][r], [5, 0][r])
        }
        0 => {
            let r = ri.min(3);
            (K_ACV[r] * 1.25 / 262_144.0, r, 0x64, 0x74, 1.0, false, [6.0, 60.0, 600.0, 1000.0][r], r as u8 + 1)
        }
        2 => {
            let r = ri.min(1);
            (1.25 / MV_DIV[r] / 262.144, r, 0x84, 0x8C, 1e-3, false, [0.06, 0.6][r], [5, 0][r])
        }
        4..=6 => {
            let u = (m - 4) as usize;
            let r = ri.min(1);
            let full = [[6.0, 10.0], [0.06, 0.6], [600e-6, 6000e-6]][u][r];
            (1.25 / (SHUNT[u] * MV_DIV[r]) / 262_144.0, u * 2 + r, 0xF4, 0x10C, [1.0, 1e-3, 1e-6][u], true, full, ((2 - u) * 2 + r) as u8)
        }
        _ => return None,
    };
    let ci = ci as u32;
    Some(Ad2Scale {
        per_code: s * cal(g + 4 * ci, 1.0) * si,
        offset: cal(o + 4 * ci, 0.0) * si,
        amps,
        ac: m == 0,
        full,
        item,
    })
}

impl Dmm {
    /// `ad2_scale_of` the configured mode / range (None: not a stock AC
    /// row, or AC+DC / the power meter, whose rows alternate).
    pub fn ad2_scale(&self) -> Option<Ad2Scale> {
        if self.acdc || self.pw.on {
            return None;
        }
        let mut a = ad2_scale_of(self.mode, self.range)?;
        if self.mode == 1 {
            if let Some((p, o)) = dc_cal(self.range) {
                (a.per_code, a.offset) = (p, o);
            }
        }
        Some(a)
    }
}

/// Ascending sort of a few (5 / <= 35) readings: insertion sort, the same
/// order as `sort_unstable_by(partial_cmp)` for numbers (NaN compares as
/// equal, so its place is not defined, as there). ~0.1 KB instead of the
/// ~3.3 KB core quicksort instantiation (region B).
/// A ring's poll count: +1, from 240 back to 120 (both multiples of the
/// ring lengths 3 and 6, so the slot `n % len` keeps turning; saturating at
/// 255 wrote slot 3 for good, the other slots frozen).
fn ring_inc(n: u8) -> u8 {
    if n >= 239 { n - 119 } else { n + 1 }
}

/// The ramp sampled every 50 ms (audit 2026-10-31: every full 255 ms poll
/// already read 1 mF within 2 %, the final waited for gates). The samples
/// since the last turn are fitted with a line; each half ramp gives a C
/// (k / slope), the last up and down ones a pair value 2 k / (|s_up| +
/// |s_down|) (an absorption current shifts the two slopes oppositely, INFERRED
/// to cancel to first order). Turns from the samples themselves, not the
/// comparator bit (device 19b6e3b7: the bit and the AD1 value disagreed by
/// up to a poll).
#[derive(Clone, Copy)]
struct CapSeg {
    t0: u64,
    t: [u16; CAP_SEG_MAX],
    v: [f32; CAP_SEG_MAX],
    n: u8,
    /// Leading samples left out of the fit (the turn's, a new row's).
    skip: u8,
    dir: i8,
    ext: f32,
    ext_k: u8,
    /// The last half ramps' C, down and up; the last pair value.
    c: [f32; 2],
    pair: f32,
    /// The last half ramp's C, negative for a falling one (DBG:CAP? field
    /// 11 on the ramp ranges).
    last: f32,
    /// This sample ended a half ramp (its value, not the running fit's).
    done: bool,
}

impl CapSeg {
    const fn new() -> Self {
        CapSeg { t0: 0, t: [0; CAP_SEG_MAX], v: [0.0; CAP_SEG_MAX], n: 0, skip: CAP_SEG_SKIP0, dir: 0, ext: 0.0, ext_k: 0, c: [0.0; 2], pair: 0.0, last: 0.0, done: false }
    }

    /// Least-squares slope (mV / ms) of samples lo..hi.
    fn slope(&self, lo: usize, hi: usize) -> Option<f32> {
        if hi < lo + CAP_SEG_MIN {
            return None;
        }
        let m = (hi - lo) as f32;
        let (mut st, mut sv) = (0.0f32, 0.0f32);
        for i in lo..hi {
            st += self.t[i] as f32;
            sv += self.v[i];
        }
        let (tm, vm) = (st / m, sv / m);
        let (mut sxy, mut sxx) = (0.0f32, 0.0f32);
        for i in lo..hi {
            let dt = self.t[i] as f32 - tm;
            sxy += dt * (self.v[i] - vm);
            sxx += dt * dt;
        }
        if sxx <= 0.0 {
            return None;
        }
        Some(sxy / sxx)
    }

    /// Samples from `k` on become the buffer (times from the first of them).
    fn shift(&mut self, k: usize) {
        let n = self.n as usize;
        let k = k.min(n);
        let base = if k < n { self.t[k] } else { 0 };
        for i in k..n {
            self.t[i - k] = self.t[i] - base;
            self.v[i - k] = self.v[i];
        }
        self.t0 += base as u64;
        self.n = (n - k) as u8;
    }

    /// The half ramp lo..hi done: its C, and the pair value once both
    /// directions have one (`Some((c, final))`).
    fn finish(&mut self, lo: usize, hi: usize, k: f32) -> Option<(f32, bool)> {
        let sl = self.slope(lo, hi)?;
        if sl * self.dir as f32 <= 0.0 {
            return None;
        }
        let c = k / sl.abs();
        if !c.is_finite() {
            return None;
        }
        self.done = true;
        self.c[(self.dir > 0) as usize] = c;
        self.last = c * self.dir as f32;
        let [d, u] = self.c;
        if d > 0.0 && u > 0.0 {
            let p = 2.0 / (1.0 / d + 1.0 / u);
            // The two directions within CAP_SEG_DU (their mean cancels the
            // absorption's recovery: device, 1 mF after the discharge, the
            // first half ramps 1009 / 973 uF, pair 991, then 982 .. 987),
            // or two pair values in a row within CAP_SEG_AGREE.
            let fin = (d - u).abs() <= CAP_SEG_DU * p || (self.pair > 0.0 && (p - self.pair).abs() <= CAP_SEG_AGREE * p);
            self.pair = p;
            return Some((p, fin));
        }
        Some((c, false))
    }

    /// One sample (ms, mV); k: C (uF) x slope (mV / ms). A value when one
    /// comes: a half ramp's or pair's (final or not), or the running fit's.
    fn add(&mut self, now: u64, v: f32, k: f32) -> Option<(f32, bool)> {
        self.done = false;
        if self.n == 0 {
            self.t0 = now;
        }
        let dt = now.saturating_sub(self.t0);
        if dt > 60_000 {
            *self = Self::new();
            self.t0 = now;
        }
        let i = self.n as usize;
        self.t[i] = now.saturating_sub(self.t0) as u16;
        self.v[i] = v;
        self.n += 1;
        let lo = (self.skip as usize).min(i);
        if self.dir == 0 {
            let d = v - self.v[lo];
            if d.abs() > CAP_SEG_HYST_MV {
                self.dir = if d > 0.0 { 1 } else { -1 };
                self.ext = v;
                self.ext_k = i as u8;
            }
        } else if (v - self.ext) * self.dir as f32 > 0.0 {
            self.ext = v;
            self.ext_k = i as u8;
        } else if (self.ext - v) * self.dir as f32 > CAP_SEG_HYST_MV {
            // A turn at the extreme: the fit up to the sample before it,
            // the samples after it the next half ramp (its first left out).
            let e = self.ext_k as usize;
            let out = self.finish(lo, e, k);
            self.shift(e + 1);
            self.skip = CAP_SEG_SKIP;
            self.dir = -self.dir;
            self.ext = v;
            self.ext_k = self.n - 1;
            return out;
        }
        if self.n as usize == CAP_SEG_MAX {
            // A long half ramp: a result from these, the last sample kept.
            let out = self.finish(lo, CAP_SEG_MAX, k);
            self.shift(CAP_SEG_MAX - 1);
            self.skip = 0;
            self.ext = v;
            self.ext_k = 0;
            return out;
        }
        if self.dir != 0 {
            let sl = self.slope(lo, self.n as usize)?;
            if sl * self.dir as f32 > 0.0 {
                return Some((k / sl.abs(), false));
            }
        }
        None
    }
}

// In SRAM: the TCM .bss is the stack's (headroom).
#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut CAP_SEG: core::mem::MaybeUninit<CapSeg> = core::mem::MaybeUninit::uninit();

/// The one `CapSeg` (call once: `Dmm::new`).
fn cap_seg_static() -> &'static mut CapSeg {
    unsafe {
        (*core::ptr::addr_of_mut!(CAP_SEG)).write(CapSeg::new());
        (*core::ptr::addr_of_mut!(CAP_SEG)).assume_init_mut()
    }
}

fn sort_f32(v: &mut [f32]) {
    for i in 1..v.len() {
        let x = v[i];
        let mut j = i;
        while j > 0 && x < v[j - 1] {
            v[j] = v[j - 1];
            j -= 1;
        }
        v[j] = x;
    }
}

// Host tests: tools/meter-test/run.sh (pure logic only; no register access).
#[cfg(test)]
#[path = "dmm_tests.rs"]
mod tests;
