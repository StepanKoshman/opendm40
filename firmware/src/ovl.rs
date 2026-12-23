//! Region D: the overlay in flash sector 11 (owner 2026-11-29,
//! docs/overlay.md). Rarely used code (the gallery first) is linked at
//! 0x080E0000 (link-native.x `.ovl`) and shipped apart from the update
//! body: the FS-loader writes only 0x08004000..0x080A0000 and erases sector
//! 11 at every install, so opendm40 programs the overlay itself.
//!
//! The release's full file (build.sh, `opendm40_v<ver>.bin`) is the update
//! file, 0xFF up to the next 4 KiB, then the overlay image. opendm40's own
//! receivers (upload.rs, vwrite.rs) cut it: the update part becomes
//! DM40FW.BIN as before, the overlay `_DM40OVL.BIN` (`NAME`: the vendor
//! FS-loader takes only dm40*.bin and never sees it). Here, at every boot
//! (native.rs pre_main, before USB): the overlay in sector 11 is used when
//! its header belongs to the installed image (the loader marker's words 1
//! and 2: body length and CRC) and its CRC-32 holds; else `_DM40OVL.BIN`
//! with such a header is programmed (erase sector 11, payload, header last,
//! the CRC read back). Anything else: `ok` stays false and nothing calls
//! into region D (app.rs gates the gallery).
//!
//! Image (32-byte header, then the payload as linked at 0x080E0020):
//!   0 MAGIC "OVL1", 1 payload bytes (multiple of 4), 2 CRC-32 (zlib) of the
//!   payload, 3 / 4 the main image's marker words 1 / 2, 5..7 the version
//!   text (build.sh; fwlist.rs labels a kept version by it).
//!
//! Safety: the only erase is sector 11 (`SN_11`, checked at compile time
//! below); the vendor bootloader (sector 0), the FS-loader and the unit's
//! data (sector 9) and the calibration (sector 10) are never erased. The
//! stock app's boot word at 0x080FF000 shares sector 11: the overlay ends
//! below it (`END`), the word reads erased afterwards, as after every
//! vendor install. A power cut while programming leaves a header-less or
//! CRC-failing sector: the next boot programs it again.

use crate::msc::BlockDevice;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub const BASE: u32 = 0x080E_0000;
/// First byte the overlay may not use: the stock app's boot word.
pub const END: u32 = 0x080F_F000;
pub const MAGIC: u32 = 0x314C_564F;
pub const HDR: usize = 32;
/// `_DM40OVL.BIN` (8.3 directory form).
pub const NAME: [u8; 11] = *b"_DM40OVLBIN";
const BLK: usize = 4096;
const MAXCL: usize = ((END - BASE) as usize).div_ceil(BLK);

/// Boot result: 0 not run / no valid marker, 1 in flash, 2 programmed now,
/// 3 no `_DM40OVL.BIN`, 4 its header or CRC does not fit the image,
/// 5 flash error (erase / program / read-back).
static ST: AtomicU8 = AtomicU8::new(0);
static OK: AtomicBool = AtomicBool::new(false);

/// Region D may be called.
#[inline(always)]
pub fn ok() -> bool {
    OK.load(Ordering::Relaxed)
}

pub fn state() -> u8 {
    ST.load(Ordering::Relaxed)
}

/// fwlist.rs made a kept version the next install: main.rs zeroes the
/// loader marker and resets (as DBG:UPDATE).
static INSTALL: AtomicBool = AtomicBool::new(false);

pub fn request_install() {
    INSTALL.store(true, Ordering::Relaxed);
}

/// Every main-loop pass (main.rs): inlined into region B.
#[inline(always)]
pub fn take_install() -> bool {
    INSTALL.swap(false, Ordering::Relaxed)
}

/// Header `h` (5 words) belongs to the image with marker `m` and fits
/// below `END`.
pub fn hdr_ok(h: &[u32], m: &[u32; 3]) -> bool {
    h.len() >= 5 && h[0] == MAGIC && h[1] >= 4 && h[1] % 4 == 0 && h[1] as usize <= (END - BASE) as usize - HDR && h[3] == m[1] && h[4] == m[2]
}

/// The header words of a 32-byte image start.
pub fn words(b: &[u8]) -> [u32; 5] {
    core::array::from_fn(|i| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]))
}

#[cfg(target_os = "none")]
fn flash(a: u32, n: usize) -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(a as *const u8, n) }
}

/// The overlay in sector 11 belongs to the image with marker `m` and its
/// CRC holds.
#[cfg(target_os = "none")]
fn in_flash(m: &[u32; 3]) -> bool {
    let h = words(flash(BASE, HDR));
    hdr_ok(&h, m) && crate::calbackup::crc32(flash(BASE + HDR as u32, h[1] as usize)) == h[2]
}

/// native.rs pre_main (before USB, no stream): use or program the overlay.
#[cfg(target_os = "none")]
#[inline(never)]
pub fn boot() {
    let st = if !crate::boot::marker_valid() {
        0
    } else {
        let m = crate::boot::marker();
        if in_flash(&m) {
            1
        } else {
            let mut disk = crate::spiflash::SpiFlash::new();
            match from_file(&mut disk, &m) {
                Ok(()) if in_flash(&m) => 2,
                Ok(()) => 5,
                Err(e) => e,
            }
        }
    };
    ST.store(st, Ordering::Relaxed);
    OK.store(st == 1 || st == 2, Ordering::Relaxed);
}

/// Check `_DM40OVL.BIN` end to end against marker `m`, then erase sector 11
/// and program it (payload first, the header last).
#[cfg(target_os = "none")]
fn from_file(dev: &mut dyn BlockDevice, m: &[u32; 3]) -> Result<(), u8> {
    let mut cl = [0u16; MAXCL];
    let (data, spc, size, n) = crate::calbackup::chain_of(dev, &NAME, &mut cl).ok_or(3)?;
    if spc != 1 {
        return Err(3);
    }
    let lba = |i: usize| data + (cl[i] as u32 - 2) * spc;
    let buf = &mut crate::diskbuf::blocks()[1];
    if !dev.read_block(lba(0), buf) {
        return Err(3);
    }
    let h = words(&buf[..HDR]);
    let total = HDR + h[1] as usize;
    if !hdr_ok(&h, m) || (size as usize) < total || n < total.div_ceil(BLK) {
        return Err(4);
    }
    let nb = total.div_ceil(BLK);
    let mut c = !0u32;
    for i in 0..nb {
        if i > 0 && !dev.read_block(lba(i), buf) {
            return Err(3);
        }
        let lo = if i == 0 { HDR } else { 0 };
        let hi = (total - i * BLK).min(BLK);
        c = crate::calbackup::crc32_upd(c, &buf[lo..hi]);
        crate::wdt::kick();
    }
    if !c != h[2] {
        return Err(4);
    }
    if !erase11() {
        return Err(5);
    }
    let mut head = [0u8; HDR];
    for i in 0..nb {
        if !dev.read_block(lba(i), buf) {
            return Err(5);
        }
        if i == 0 {
            head.copy_from_slice(&buf[..HDR]);
        }
        let lo = if i == 0 { HDR } else { 0 };
        let hi = (total - i * BLK).min(BLK);
        if !program(BASE + (i * BLK + lo) as u32, &buf[lo..hi]) {
            return Err(5);
        }
    }
    if program(BASE, &head) { Ok(()) } else { Err(5) }
}

const FMC_KEY: u32 = 0x4002_3C04;
const FMC_STAT: u32 = 0x4002_3C0C;
const FMC_CTL: u32 = 0x4002_3C10;
const STAT_BUSY: u32 = 1 << 16;
const STAT_ERR: u32 = 0x1F2;
const STAT_CLEAR: u32 = 0x1F3;
const CTL_PG: u32 = 1;
const CTL_SER: u32 = 1 << 1;
const CTL_SN_MASK: u32 = 0x1F << 3;
/// Sector 11 (0x080E0000..0x08100000) in FMC_CTL SN (bits 7:3).
const SN_11: u32 = 11 << 3;
const _: () = assert!(SN_11 == 0x58 && BASE == 0x080E_0000);
const CTL_PSZ_MASK: u32 = 0x300;
const CTL_PSZ_32: u32 = 0x200;
const CTL_START: u32 = 1 << 16;
const CTL_LK: u32 = 1 << 31;

#[cfg(target_os = "none")]
fn unlock() {
    use crate::mmio::*;
    unsafe {
        if r32(FMC_CTL) & CTL_LK != 0 {
            w32(FMC_KEY, 0x4567_0123);
            w32(FMC_KEY, 0xCDEF_89AB);
        }
    }
}

/// Wait for the FMC (the CPU stalls on its flash fetches while an erase
/// runs; this loop only sees the end) and read its error bits.
#[cfg(target_os = "none")]
fn wait() -> bool {
    use crate::mmio::*;
    let mut n = 0u32;
    while unsafe { r32(FMC_STAT) } & STAT_BUSY != 0 {
        n += 1;
        if n & 0xFF == 0 {
            crate::wdt::kick();
        }
        if n >= 0x400_0000 {
            return false;
        }
    }
    unsafe { r32(FMC_STAT) & STAT_ERR == 0 }
}

/// Erase sector 11 and check it reads erased.
#[cfg(target_os = "none")]
fn erase11() -> bool {
    use crate::mmio::*;
    crate::wdt::kick();
    unlock();
    let ok = unsafe {
        let mut ok = wait();
        w32(FMC_STAT, STAT_CLEAR);
        modify32(FMC_CTL, CTL_PSZ_MASK | CTL_SN_MASK | CTL_PG, CTL_PSZ_32 | CTL_SER | SN_11);
        modify32(FMC_CTL, 0, CTL_START);
        core::arch::asm!("dsb");
        ok &= wait();
        modify32(FMC_CTL, CTL_SER | CTL_SN_MASK, 0);
        modify32(FMC_CTL, 0, CTL_LK);
        ok
    };
    crate::wdt::kick();
    ok && flash(BASE, (END - BASE) as usize).iter().all(|&b| b == 0xFF)
}

/// Program `d` (a multiple of 4 bytes) at `a` (erased), read it back.
#[cfg(target_os = "none")]
fn program(a: u32, d: &[u8]) -> bool {
    use crate::mmio::*;
    if a < BASE || a as usize + d.len() > END as usize || d.len() % 4 != 0 {
        return false;
    }
    unlock();
    let mut ok = true;
    unsafe {
        ok &= wait();
        w32(FMC_STAT, STAT_CLEAR);
        modify32(FMC_CTL, CTL_PSZ_MASK | CTL_SER, CTL_PSZ_32 | CTL_PG);
        for (i, w) in d.chunks_exact(4).enumerate() {
            let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            if v != 0xFFFF_FFFF {
                w32(a + 4 * i as u32, v);
                core::arch::asm!("dsb");
                if !wait() {
                    ok = false;
                    break;
                }
            }
            if i & 0xFF == 0 {
                crate::wdt::kick();
            }
        }
        modify32(FMC_CTL, CTL_PG, 0);
        modify32(FMC_CTL, 0, CTL_LK);
    }
    ok && flash(a, d.len()) == d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header() {
        let m = [0, 0x1234, 0x1_ABCD];
        let h = [MAGIC, 8, 0, 0x1234, 0x1_ABCD];
        assert!(hdr_ok(&h, &m));
        assert!(!hdr_ok(&[MAGIC, 8, 0, 0x1235, 0x1_ABCD], &m));
        assert!(!hdr_ok(&[MAGIC, 6, 0, 0x1234, 0x1_ABCD], &m));
        assert!(!hdr_ok(&[MAGIC, END - BASE, 0, 0x1234, 0x1_ABCD], &m));
        assert!(hdr_ok(&[MAGIC, END - BASE - HDR as u32, 0, 0x1234, 0x1_ABCD], &m));
        let mut b = [0u8; 20];
        b[..4].copy_from_slice(&MAGIC.to_le_bytes());
        assert_eq!(words(&b)[0], MAGIC);
    }
}
