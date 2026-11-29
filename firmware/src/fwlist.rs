//! Firmware versions kept on the SPI disk (owner 2026-11-29,
//! docs/overlay.md "Firmware versions"): Settings > Device > Versions.
//! Lives in the overlay (region D, ovl.rs): reached only with ovl::ok().
//!
//! A kept version is a pair of root files `_FWnnn.BIN` (its update file)
//! and `_FWnnn.OVL` (its overlay image, when it had one). The names match
//! no dm40*.bin, so the vendor FS-loader never takes them, and fatren /
//! upload never delete them. Every on-meter install (the USB disk's "Install
//! it now?" Yes, this page) first keeps the running version (`keep_running`:
//! the update file rebuilt from flash, calbackup::FwFile, and the overlay
//! from sector 11; skipped when an equal one is kept, refused past MAX).
//! Installing a kept version renames its pair to DM40FW.BIN and
//! _DM40OVL.BIN (no data copy; the pair leaves the list: the FS-loader
//! deletes DM40FW.BIN once installed) and asks for the loader install
//! (ovl::request_install, main.rs: as DBG:UPDATE).
//!
//! The label of a version: the overlay header's version text (build.sh,
//! words 5..7; "(no number)" when empty: test builds before it); "stock /
//! other" for a file without an overlay (the stock firmware, opendm40
//! before 0.4.30). The USB disk's install question also keeps a received
//! file here (Keep: `keep_received`).
//!
//! Page (ui::list_page rows): "Installed" and the running version, then
//! the kept ones. A tap selects a row ("Install? Tap again"), a second tap
//! on it installs; a long press asks "Delete? Tap again". Disk errors and
//! a busy disk end in a toast text (`Out::Toast`).

use crate::fatren::{le16, le32, parse_bpb, sfn_is, Vol};
use crate::msc::BlockDevice;

const BLK: usize = 4096;
const PER: u32 = (BLK / 32) as u32;
/// Kept versions at most (one list page with the "Installed" row).
pub const MAX: usize = 8;

#[derive(Clone, Copy)]
struct Kept {
    n: u16,
    ver: [u8; 12],
    ovl: bool,
    /// Its update header equals the installed image's (the loader marker).
    cur: bool,
    /// Its update header's words 1 / 2 (length, CRC).
    w: (u32, u32),
}

const K0: Kept = Kept { n: 0, ver: [0; 12], ovl: false, cur: false, w: (0, 0) };

struct St {
    k: [Kept; MAX],
    nk: usize,
    /// Selected row (1.. = kept index + 1; 0 none) and whether for a
    /// delete. (All-zero initial value: .bss, not a .data image in region B.)
    sel: usize,
    del: bool,
    err: bool,
}

// Backup SRAM (.bkp_bss: CPU only, zeroed at reset), not the TCM: the
// stack's 20 KiB headroom (build.sh) had no room for it.
#[cfg_attr(target_os = "none", link_section = ".bkp_bss")]
static mut ST: St = St { k: [K0; MAX], nk: 0, sel: 0, del: false, err: false };

fn st() -> &'static mut St {
    unsafe { &mut *core::ptr::addr_of_mut!(ST) }
}

pub enum Out {
    None,
    /// The install is asked for (the meter resets).
    Installing,
    Toast(&'static str),
}

fn name(n: u16, ext: &[u8; 3]) -> [u8; 11] {
    crate::calbackup::numbered_name(b"_FW", n, ext)
}

fn vol(dev: &mut dyn BlockDevice) -> Option<Vol> {
    if !dev.present() || dev.block_size() as usize != BLK {
        return None;
    }
    let buf = &mut crate::diskbuf::blocks()[0];
    if !dev.read_block(0, buf) {
        return None;
    }
    parse_bpb(buf, dev.block_count())
}

/// Every live root entry (not a long name, a directory or a label) to `f`
/// (entry bytes); `f` returns false to stop.
fn each_root(dev: &mut dyn BlockDevice, v: &Vol, f: &mut dyn FnMut(&[u8]) -> bool) -> bool {
    let buf = &mut crate::diskbuf::blocks()[0];
    for blk in 0..v.root_blocks {
        if !dev.read_block(v.root_start + blk, buf) {
            return false;
        }
        for i in 0..PER {
            if blk * PER + i >= v.root_entries {
                return true;
            }
            let e = &buf[(i * 32) as usize..(i * 32 + 32) as usize];
            if e[0] == 0 {
                return true;
            }
            if e[0] == 0xE5 || e[11] & 0x3F == 0x0F || e[11] & 0x18 != 0 {
                continue;
            }
            if !f(e) {
                return true;
            }
        }
    }
    true
}

/// `_FWnnn` + ext: n.
fn kept_number(e: &[u8], ext: &[u8; 3]) -> Option<u16> {
    let d = &e[3..6];
    if !d.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = (d[0] - b'0') as u16 * 100 + (d[1] - b'0') as u16 * 10 + (d[2] - b'0') as u16;
    sfn_is(e, &name(n, ext)).then_some(n)
}

/// First block of the file whose root entry is `e` into blocks()[1].
fn first_block(dev: &mut dyn BlockDevice, v: &Vol, start: u32) -> Option<&'static [u8; BLK]> {
    let b = &mut crate::diskbuf::blocks()[1];
    (start >= 2 && dev.read_block(v.clba(start), b)).then_some(&*b)
}

/// Scan the root: the kept pairs (sorted by number), their labels and
/// which one is the installed image.
fn scan(dev: &mut dyn BlockDevice) -> Option<()> {
    let s = st();
    s.nk = 0;
    let v = vol(dev)?;
    let mut bins = [(0u16, 0u32); MAX];
    let mut nb = 0;
    let mut ovls = [(0u16, 0u32); MAX];
    let mut no = 0;
    if !each_root(dev, &v, &mut |e| {
        let start = le16(e, 0x1A);
        if let Some(n) = kept_number(e, b"BIN") {
            if nb < MAX {
                bins[nb] = (n, start);
                nb += 1;
            }
        } else if let Some(n) = kept_number(e, b"OVL") {
            if no < MAX {
                ovls[no] = (n, start);
                no += 1;
            }
        }
        true
    }) {
        return None;
    }
    // Insertion sort by number (core's sort would be a generic instance in
    // region B).
    for i in 1..nb {
        let mut j = i;
        while j > 0 && bins[j - 1].0 > bins[j].0 {
            bins.swap(j - 1, j);
            j -= 1;
        }
    }
    let m = crate::boot::marker();
    for &(n, start) in &bins[..nb] {
        let mut k = Kept { n, ..K0 };
        if let Some(b) = first_block(dev, &v, start) {
            let h = crate::fatren::header_of(&b[..]);
            k.w = (le32(&h, 4), le32(&h, 8));
            k.cur = crate::boot::marker_valid() && k.w == (m[1], m[2]);
        }
        if let Some(&(_, os)) = ovls[..no].iter().find(|o| o.0 == n) {
            if let Some(b) = first_block(dev, &v, os) {
                if crate::ovl::words(&b[..32])[0] == crate::ovl::MAGIC {
                    k.ovl = true;
                    k.ver.copy_from_slice(&b[20..32]);
                }
            }
        }
        s.k[s.nk] = k;
        s.nk += 1;
    }
    Some(())
}

/// Settings > Device > Versions: scan, then `draw`.
#[cfg(target_os = "none")]
#[inline(never)] // region D: never inlined into a region B caller
pub fn open() {
    let s = st();
    s.sel = 0;
    s.err = scan(crate::upload::spi()).is_none();
}

fn label(k: &Kept) -> &str {
    if !k.ovl {
        return crate::ovl_str!("stock / other");
    }
    let n = k.ver.iter().position(|&c| c == 0 || c == 0xFF).unwrap_or(12);
    match core::str::from_utf8(&k.ver[..n]) {
        Ok(t) if n > 0 => t,
        _ => crate::ovl_str!("(no number)"),
    }
}

#[inline(never)] // region D: never inlined into a region B caller
pub fn draw() {
    let s = st();
    let mut names: [&str; MAX + 1] = [crate::ovl_str!(""); MAX + 1];
    let mut vals: [&str; MAX + 1] = [crate::ovl_str!(""); MAX + 1];
    names[0] = crate::ovl_str!("Installed");
    vals[0] = crate::ident::VERSION;
    for (i, k) in s.k[..s.nk].iter().enumerate() {
        names[i + 1] = label(k);
        vals[i + 1] = if s.sel == i + 1 {
            if s.del { crate::ovl_str!("Delete? Tap again") } else { crate::ovl_str!("Install? Tap again") }
        } else if k.cur {
            crate::ovl_str!("(installed)")
        } else {
            crate::ovl_str!("")
        };
    }
    let n = 1 + s.nk;
    crate::ui::list_page(crate::ovl_str!("Versions"), &names[..n], &vals[..n]);
    if s.err {
        crate::ui::list_note(crate::ovl_str!("Disk read error"));
    } else if s.nk == 0 {
        crate::ui::list_note(crate::ovl_str!("Each install keeps the version it replaces here"));
    }
}

/// A tap / long press at `y` (below the title bar).
#[cfg(target_os = "none")]
#[inline(never)] // region D: never inlined into a region B caller
pub fn touch(y: u16, long: bool) -> Out {
    let s = st();
    let Some(r) = crate::ui::list_hit(y, 1 + s.nk) else { return Out::None };
    if r == 0 {
        return Out::None;
    }
    match (s.sel, s.del) {
        (sr, del) if sr == r && !long => {
            s.sel = 0;
            let k = s.k[r - 1];
            let res = if del { delete(crate::upload::spi(), k.n) } else { install(crate::upload::spi(), k.n) };
            open();
            draw();
            match res {
                Ok(true) => Out::Installing,
                Ok(false) => Out::None,
                Err(e) => Out::Toast(e),
            }
        }
        _ => {
            s.sel = r;
            s.del = long;
            draw();
            Out::None
        }
    }
}

fn busy() -> Option<&'static str> {
    (crate::upload::busy() || crate::screenshot::busy() || crate::csvlog::writing() || crate::fastlog::holds_disk()).then_some(crate::ovl_str!("Disk busy"))
}

/// Delete kept version `n` (both files). Ok(false): stay on the page.
fn delete(dev: &mut dyn BlockDevice, n: u16) -> Result<bool, &'static str> {
    if let Some(e) = busy() {
        return Err(e);
    }
    let v = vol(dev).ok_or(crate::ovl_str!("Disk error"))?;
    crate::upload::delete_root(dev, &v, &name(n, b"OVL"))?;
    crate::upload::delete_root(dev, &v, &name(n, b"BIN"))?;
    Ok(false)
}

/// Keep the running version, then make kept version `n` the next install
/// and ask for it. Ok(true): the meter resets.
fn install(dev: &mut dyn BlockDevice, n: u16) -> Result<bool, &'static str> {
    if let Some(e) = busy() {
        return Err(e);
    }
    crate::ui::list_note(crate::ovl_str!("Saving the installed version..."));
    // A full list does not stop the install (the running version is then
    // not kept).
    match keep_running(dev) {
        Err(e) if e != FULL => return Err(e),
        _ => {}
    }
    let v = vol(dev).ok_or(crate::ovl_str!("Disk error"))?;
    // Its update header (for the boot tag, boot::note_update).
    let mut start = 0;
    each_root(dev, &v, &mut |e| {
        if sfn_is(e, &name(n, b"BIN")) {
            start = le16(e, 0x1A);
            return false;
        }
        true
    });
    let h = crate::fatren::header_of(&first_block(dev, &v, start).ok_or(crate::ovl_str!("Disk error"))?[..]);
    if !crate::fatren::header_valid(&h) {
        return Err(crate::ovl_str!("Not an update file"));
    }
    let [buf, tmp, _] = crate::diskbuf::blocks();
    crate::fatren::delete_updates(dev, buf, tmp).ok_or(crate::ovl_str!("Disk error"))?;
    crate::upload::delete_root(dev, &v, &crate::ovl::NAME)?;
    crate::upload::rename_root(dev, &v, &name(n, b"OVL"), &crate::ovl::NAME)?;
    if !crate::upload::rename_root(dev, &v, &name(n, b"BIN"), &crate::upload::NAME)? {
        return Err(crate::ovl_str!("Disk error"));
    }
    crate::boot::note_update(&h);
    crate::ovl::request_install();
    Ok(true)
}

/// Keep the running version as `_FWnnn.BIN` (+ `.OVL` from sector 11 when
/// the overlay is valid), unless an equal one is kept. Before every
/// on-meter install (vwrite's Yes, `install`).
#[inline(never)] // region D: never inlined into a region B caller
pub fn keep_running(dev: &mut dyn BlockDevice) -> Result<(), &'static str> {
    scan(dev).ok_or(crate::ovl_str!("Disk error"))?;
    let s = st();
    if s.k[..s.nk].iter().any(|k| k.cur) {
        return Ok(());
    }
    if s.nk >= MAX {
        return Err(FULL);
    }
    #[cfg(target_os = "none")]
    {
        let flash = unsafe { core::slice::from_raw_parts(crate::calbackup::FW_BASE as *const u8, crate::calbackup::FW_MAX_BODY) };
        let fw = crate::calbackup::FwFile::from_flash(flash).ok_or(crate::ovl_str!("No valid image"))?;
        let n = crate::calbackup::free_number(dev, b"_FW", b"BIN").ok_or("Disk error")?;
        if crate::ovl::ok() {
            let h = crate::ovl::words(unsafe { core::slice::from_raw_parts(crate::ovl::BASE as *const u8, 20) });
            let img = unsafe { core::slice::from_raw_parts(crate::ovl::BASE as *const u8, crate::ovl::HDR + h[1] as usize) };
            ok(crate::calbackup::write_file(dev, name(n, b"OVL"), &img))?;
        }
        ok(crate::calbackup::write_file(dev, name(n, b"BIN"), &fw))?;
    }
    Ok(())
}

/// The USB disk's install question answered Keep (or not at all):
/// DM40FW.BIN becomes `_FWnnn.BIN`, a `_DM40OVL.BIN` naming that update
/// `_FWnnn.OVL` (renames: no copy). Err (the caller deletes it): no valid
/// file, an equal version already kept, a full list, a disk error.
#[inline(never)] // region D
pub fn keep_received(dev: &mut dyn BlockDevice) -> Result<(), &'static str> {
    let v = vol(dev).ok_or(FULL)?;
    let (mut fs, mut os) = (0, 0);
    each_root(dev, &v, &mut |e| {
        if sfn_is(e, &crate::upload::NAME) {
            fs = le16(e, 0x1A);
        } else if sfn_is(e, &crate::ovl::NAME) {
            os = le16(e, 0x1A);
        }
        true
    });
    let h = crate::fatren::header_of(&first_block(dev, &v, fs).ok_or(FULL)?[..]);
    if !crate::fatren::header_valid(&h) {
        return Err(FULL);
    }
    let (w1, w2) = (le32(&h, 4), le32(&h, 8));
    let ovl = first_block(dev, &v, os).is_some_and(|b| {
        let o = crate::ovl::words(&b[..32]);
        o[0] == crate::ovl::MAGIC && o[3] == w1 && o[4] == w2
    });
    scan(dev).ok_or(FULL)?;
    let s = st();
    if s.nk >= MAX || s.k[..s.nk].iter().any(|k| k.w == (w1, w2)) {
        return Err(FULL);
    }
    let n = crate::calbackup::free_number(dev, b"_FW", b"BIN").ok_or(FULL)?;
    if ovl {
        crate::upload::rename_root(dev, &v, &crate::ovl::NAME, &name(n, b"OVL"))?;
    }
    if crate::upload::rename_root(dev, &v, &crate::upload::NAME, &name(n, b"BIN"))? { Ok(()) } else { Err(FULL) }
}

const FULL: &str = "Version list full";

fn ok(r: crate::calbackup::Result) -> Result<(), &'static str> {
    use crate::calbackup::Status::*;
    match r.status {
        Written | Present => Ok(()),
        NoSpace => Err(crate::ovl_str!("Disk full")),
        _ => Err(crate::ovl_str!("Disk error")),
    }
}
