//! One run of SRAM for the scope record and for three buffers that stand
//! idle while it is long (docs/ram-budget.md "The record's memory").
//!
//!   0 .. CAP        the record's own part (every timebase, always there)
//!   CAP .. FIFO_AT  the reserve: free SRAM kept for later features (XTRA)
//!   FIFO_AT ..      the recording FIFO (csvlog.rs, lent to fastlog.rs)
//!   STORE_AT ..     the scope page's CH2 samples (scope_ch2.rs)
//!   RING_AT .. ALL  the DMM stream's ring (logger.rs)
//!
//! Units: raw samples (u16). A STOP, a Single sweep and DIGitize capture up
//! to the lowest part in use (scope.rs `room`), and the digital phosphor's
//! cells stand just below it; the running frames stay below CAP. A borrower
//! asks for its part before its first write (`Scope::vacate`, whose `Lent`
//! the starts take, so none can forget it): the scope stops a capture that
//! reaches it and shortens a stopped record to what is left.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Slots in front of the record for the samples a linear record discards
/// (dlog::scope_stale_head, at most 28 at 66.7 MS/s): the DMA starts at
/// pre[PRE - k], so the record's sample 0 lands at buf[0].
pub const PRE: usize = 28;
/// The record's own part. Debug builds with RAM-hungry features (dbg-touch
/// 1.9 KB, acdc-trace 1.8 KB, acdc-meth 0.5 KB) give up 1 K samples each.
pub const CAP: usize = (47
    - cfg!(feature = "dbg-touch") as usize
    - cfg!(feature = "acdc-trace") as usize
    - cfg!(feature = "acdc-meth") as usize)
    * 1024;
/// The SRAM reserve (8 KiB; a free block at the end of the SRAM until
/// 2026-12-23): only the long records and the phosphor use it, so a new
/// feature may take from it.
pub const XTRA: usize = 4096;
/// The recording FIFO's bytes.
pub const FIFO_B: usize = 8192;
/// CH2's samples (i16).
pub const STORE_N: usize = 4096;
/// The stream ring's bytes.
pub const RING_B: usize = 16384;

pub const FIFO_AT: usize = CAP + XTRA;
pub const STORE_AT: usize = FIFO_AT + FIFO_B / 2;
pub const RING_AT: usize = STORE_AT + STORE_N;
pub const ALL: usize = RING_AT + RING_B / 2;
const _: () = assert!(CAP % 4 == 0 && XTRA % 4 == 0 && PRE % 2 == 0);

/// `buf` is word-aligned (PRE * 2 = 56 bytes) for pack10 / cring word
/// access, and so is each part.
#[repr(C, align(4))]
pub struct Mem {
    pub pre: [u16; PRE],
    pub buf: [u16; ALL],
    /// A packed read at the very end takes up to 3 bytes more.
    _end: u32,
}

#[cfg_attr(target_os = "none", link_section = ".dmabuf")]
pub static mut MEM: Mem = Mem { pre: [0; PRE], buf: [0; ALL], _end: 0 };

/// Address of sample slot `i`.
#[inline(always)]
pub fn at(i: usize) -> *mut u16 {
    // SAFETY: i <= ALL (the callers' constants).
    unsafe { (core::ptr::addr_of_mut!(MEM.buf) as *mut u16).add(i) }
}

#[inline(always)]
pub fn fifo() -> *mut [u8; FIFO_B] {
    at(FIFO_AT) as *mut [u8; FIFO_B]
}
#[inline(always)]
pub fn store() -> *mut [i16; STORE_N] {
    at(STORE_AT) as *mut [i16; STORE_N]
}
#[inline(always)]
pub fn ring() -> *mut u8 {
    at(RING_AT) as *mut u8
}

/// Where the scope's own use ends now (samples; the record in flight or
/// stored, the phosphor's cells): scope.rs keeps it.
pub static REACH: AtomicUsize = AtomicUsize::new(0);

/// The recording FIFO is not under a scope record (csvlog.rs `Cat`, which
/// keeps a reply in it while nothing records).
#[inline(always)]
pub fn fifo_free() -> bool {
    REACH.load(Relaxed) <= FIFO_AT
}

/// The scope has left a part (`Scope::vacate`): what a borrower's start
/// takes.
pub struct Lent(pub(crate) ());

/// The part a borrower writes (its first slot).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// csvlog.rs / fastlog.rs.
    Fifo = FIFO_AT as isize,
    /// The scope page's CH2: its samples and the stream's ring.
    Ch2 = STORE_AT as isize,
    /// A logger session.
    Ring = RING_AT as isize,
}
