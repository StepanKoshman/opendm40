//! The fault record (owner 2026-12-22: "stability first"). The release
//! image has no panic text (build.sh -Cpanic=immediate-abort): an index out
//! of range, a division by zero, `clamp` with min > max or a bad access is a
//! HardFault. Until then every exception ended in `b .`: a frozen meter for
//! the watchdog's 16..20 s and no trace of where it happened.
//!
//! Now shim.rs `default_handler` comes here: the exception frame, the fault
//! status registers and the return addresses found on the stack go to the
//! backup SRAM (`REC`, between `.bkp_bss` and the settings' sequence words;
//! nothing at boot clears it), then SYSRESETREQ at once. The shim counts it
//! as a crash (boot.rs Reason::Fault); from the `SLOW_FROM`th in a row on
//! the handler waits for the watchdog as before, so a fault at start-up is
//! not a fast loop, and the measurement starts at its defaults (app.rs).
//!
//! Shown: a toast after the restart, Settings > Device info "Last fault"
//! (PC < caller; until another image is installed), `DBG:FAULT?` (USB).
//! tools/fault.py names the functions with the build's symbols (the CI
//! log's `symbols-b64`, tools/size-report.py).

use crate::mmio::{r32, w32};
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// WORDS words below persist.rs BKP_SEQ (link-native.x BKPSRAM ends here).
pub const REC: u32 = 0x4002_4F80;
const _: () = assert!(REC + 4 * WORDS <= 0x4002_4FE8, "the fault record overlaps the settings' sequence words");
const TAG: u32 = 0x3154_4C46; // "FLT1"
/// The words: 0 TAG, 1 bit 0 not reported yet, bits 8..15 the view (ui::View
/// order), 16..24 the exception number (3
/// a fault, guard::EXC the hang timer), bit 31 the frame was not readable; 2 PC, 3 LR, 4 xPSR, 5 CFSR,
/// 6 HFSR, 7 BFAR (MMFAR when CFSR says so), 8 SP at the fault, 9 uptime ms, 10 the image (loader
/// marker word 0), 11..15 r0 r1 r2 r3 r12, 16..23 return addresses on the
/// stack (nearest first), 24 the sum of 2..23.
const WORDS: u32 = 25;
const TRACE: u32 = 16;
const SUM: u32 = 24;
/// Crashes in a row (boot.rs BKP_CRASH) from which a fault waits for the
/// watchdog instead of resetting at once.
const SLOW_FROM: u32 = 3;

/// The main loop's time and the view, for the record.
static UP: AtomicU32 = AtomicU32::new(0);
static VIEW: AtomicU8 = AtomicU8::new(0);

/// Every main-loop pass.
#[inline(always)]
pub fn pass(now: u64) {
    UP.store(now as u32, Ordering::Relaxed);
}

/// App::show.
#[inline(always)]
pub fn view(v: u8) {
    VIEW.store(v, Ordering::Relaxed);
}

fn rd(i: u32) -> u32 {
    unsafe { r32(REC + 4 * i) }
}

fn wr(i: u32, v: u32) {
    unsafe { w32(REC + 4 * i, v) }
}

#[link_section = ".text.tcor_cold"]
fn sum() -> u32 {
    let mut s = TAG;
    let mut i = 2;
    while i < SUM {
        s = s.wrapping_add(rd(i));
        i += 1;
    }
    s
}

#[link_section = ".text.tcor_cold"]
fn valid() -> bool {
    rd(0) == TAG && rd(SUM) == sum()
}

/// `v` looks like a return address: Thumb, in our flash, after a BL / BLX.
unsafe fn is_ret(v: u32) -> bool {
    let a = v & !1;
    if v & 1 == 0 || !((0x0800_4010..0x080A_0000).contains(&a) || (0x080E_0040..0x080F_F000).contains(&a)) {
        return false;
    }
    let h1 = ((a - 4) as *const u16).read_volatile();
    let h2 = ((a - 2) as *const u16).read_volatile();
    (h1 & 0xF800 == 0xF000 && h2 & 0xD000 == 0xD000) || h2 & 0xFF87 == 0x4780
}

/// From shim.rs `default_handler`: `frame` = MSP at the exception's entry,
/// `exc` = EXC_RETURN. Nothing here may panic (a fault in the HardFault
/// handler locks the core up: the watchdog resets, as before).
#[no_mangle]
#[link_section = ".text.tcor_cold"]
pub unsafe extern "C" fn fault_entry(frame: u32, exc: u32) -> ! {
    const TCM: u32 = 0x1000_0000;
    const TOP: u32 = 0x1001_0000;
    crate::boot::bkp_enable();
    wr(0, 0);
    let ok = frame & 3 == 0 && frame >= TCM && frame <= TOP - 32;
    let f = |i: u32| if ok { r32(frame + 4 * i) } else { 0 };
    let ipsr: u32;
    core::arch::asm!("mrs {}, ipsr", out(reg) ipsr, options(nomem, nostack, preserves_flags));
    wr(1, 1 | (VIEW.load(Ordering::Relaxed) as u32) << 8 | (ipsr & 0x1FF) << 16 | (!ok as u32) << 31);
    wr(2, f(6));
    wr(3, f(5));
    wr(4, f(7));
    let cfsr = r32(0xE000_ED28);
    wr(5, cfsr);
    wr(6, r32(0xE000_ED2C)); // HFSR
    wr(7, r32(if cfsr & 1 << 7 != 0 { 0xE000_ED34 } else { 0xE000_ED38 }));
    wr(8, frame);
    wr(9, UP.load(Ordering::Relaxed));
    wr(10, crate::boot::marker_word0());
    let mut i = 0;
    while i < 5 {
        wr(11 + i, f(i));
        i += 1;
    }
    // Return addresses above the frame (26 words with the FP registers).
    let mut n = TRACE;
    if ok {
        let mut a = frame + if exc & 0x10 == 0 { 104 } else { 32 };
        while a < TOP && n < SUM {
            let v = r32(a);
            if is_ret(v) {
                wr(n, v & !1);
                n += 1;
            }
            a += 4;
        }
    }
    while n < SUM {
        wr(n, 0);
        n += 1;
    }
    wr(SUM, sum());
    wr(0, TAG);
    if crate::boot::crashes() + 1 >= SLOW_FROM && ipsr != crate::guard::EXC {
        loop {} // the FWDGT resets (16..20 s)
    }
    crate::boot::sysreset()
}

/// The shim, once per boot: a record this boot has not reported yet, as its
/// reset reason (else None).
#[link_section = ".text.tcor_cold"]
pub fn take() -> crate::boot::Reason {
    let w = rd(1);
    if !valid() || w & 1 == 0 {
        return crate::boot::Reason::None;
    }
    wr(1, w & !1);
    if w >> 16 & 0x1FF == crate::guard::EXC {
        crate::boot::Reason::Hang
    } else {
        crate::boot::Reason::Fault
    }
}

/// (PC, the nearest caller) of a record made by the running image.
#[link_section = ".text.tcor_cold"]
pub fn last() -> Option<(u32, u32)> {
    (valid() && rd(10) == crate::boot::marker_word0()).then(|| (rd(2), rd(TRACE)))
}

/// DBG:FAULT TEST | HANG | NULL | STACK: one on purpose, for a check of the
/// guards (guard.rs) on the unit. False: no such name.
#[inline(never)]
#[link_section = ".text.tcor_cold"]
pub fn test(a: &[u8]) -> bool {
    #[inline(never)]
    #[link_section = ".text.tcor_cold"]
    fn deep(n: u32) -> u32 {
        let b = core::hint::black_box([n; 64]);
        deep(n + 1) + b[n as usize & 63]
    }
    match a.first().map(|c| c.to_ascii_uppercase()) {
        Some(b'T') => panic!(),
        Some(b'H') => loop {
            core::hint::spin_loop();
        },
        Some(b'N') => unsafe { r32(core::hint::black_box(8)) != 0 },
        Some(b'S') => deep(1) != 0,
        _ => false,
    }
}

/// DBG:FAULT?: NONE, or `F1,` and words 1..23 in hex.
#[inline(never)]
#[link_section = ".text.tcor_cold"]
pub fn put(s: &mut crate::scpi::Scpi) {
    s.len = 0;
    if !valid() {
        s.put_bytes(b"NONE");
        return;
    }
    s.put_bytes(b"F1");
    for i in 1..SUM {
        s.put_bytes(b",");
        let (t, n) = hex(rd(i));
        s.put_bytes(t.get(n..).unwrap_or(b"0"));
    }
}

/// `v` in hex, right-aligned in 8 characters, and its first digit's index.
#[inline(never)]
#[link_section = ".text.tcor_cold"]
pub fn hex(mut v: u32) -> ([u8; 8], usize) {
    let mut t = [b'0'; 8];
    let mut n = 8;
    for c in t.iter_mut().rev() {
        let d = (v & 15) as u8;
        *c = if d < 10 { b'0' + d } else { b'A' - 10 + d };
        n -= 1;
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    (t, n)
}
