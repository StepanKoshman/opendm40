//! The long scope record above scope::PK_FS, packed while it is captured
//! (owner 2026-12-23: the stock's 65 520 samples and more): the DMA fills a
//! small raw staging ring, and each of its halves (the DMA's half / full
//! interrupt, scope_fast.rs) goes into a ring of packed 10-bit codes
//! (pack10.rs) that takes 5/8 of the bytes, so the same memory holds 1.6 x
//! the samples. Pure bookkeeping over two pointers: no hardware here (host
//! test: tools/trig-test).

use crate::pack10;

/// Samples packed at a time (arm.rs `pack16`: whole words on both sides).
pub const BLK: usize = 16;

pub struct PackRing {
    /// The staging ring: `s` raw samples (a multiple of BLK).
    stg: *const u16,
    s: usize,
    /// The packed ring: `cap` samples (a multiple of BLK), its next slot,
    /// the staging ring's next one to take.
    ring: *mut u8,
    cap: usize,
    wp: usize,
    rd: usize,
    /// Samples taken since `new`; at most `lim` are (a linear record).
    n: u64,
    lim: u64,
}

impl PackRing {
    pub const NONE: PackRing = PackRing { stg: core::ptr::null(), s: 0, ring: core::ptr::null_mut(), cap: 0, wp: 0, rd: 0, n: 0, lim: 0 };

    /// # Safety
    /// `stg` (s raw samples) and `ring` (cap x 5 / 4 bytes) are word-aligned,
    /// apart, and this ring's while it is used.
    pub unsafe fn new(stg: *const u16, s: usize, ring: *mut u8, cap: usize, lim: u64) -> PackRing {
        PackRing { stg, s, ring, cap, wp: 0, rd: 0, n: 0, lim }
    }

    #[inline(always)]
    pub fn n(&self) -> u64 {
        self.n
    }

    /// The linear record is complete.
    #[inline(always)]
    pub fn full(&self) -> bool {
        self.n >= self.lim
    }

    /// Take the whole blocks the DMA has written: `wr` = its next slot (the
    /// 2 newest samples may still be on their way to the memory). How many.
    #[inline(never)] // one copy: the interrupt and the main loop
    pub fn take(&mut self, wr: usize) -> usize {
        let mut k = (if wr >= self.rd { wr - self.rd } else { wr + self.s - self.rd }).saturating_sub(2) / BLK * BLK;
        // (A linear record's `lim` is a multiple of BLK.)
        let left = self.lim - self.n;
        if left < k as u64 {
            k = left as usize / BLK * BLK;
        }
        let all = k;
        while k > 0 {
            let m = k.min(self.s - self.rd).min(self.cap - self.wp);
            // SAFETY: `new`; rd + m <= s, wp + m <= cap, all multiples of
            // BLK.
            unsafe { pack10::arm::pack16(self.stg.add(self.rd), self.ring.add(self.wp / 4 * 5), m / BLK) };
            self.rd += m;
            if self.rd == self.s {
                self.rd = 0;
            }
            self.wp += m;
            if self.wp == self.cap {
                self.wp = 0;
            }
            self.n += m as u64;
            k -= m;
        }
        all
    }

    /// The DMA has stopped at `wr`: the rest too (a block and 2 samples at
    /// most). The last call.
    pub fn finish(&mut self, wr: usize) {
        self.take(wr);
        while self.rd != wr && self.n < self.lim {
            let b = self.wp * 10;
            // SAFETY: as `take`; the read-modify-write of 4 bytes ends at
            // most 3 bytes past the ring's own (the staging ring follows,
            // rewritten with what it held).
            unsafe { pack10::set_at(self.ring, b >> 3, (b & 7) as u32, *self.stg.add(self.rd)) };
            self.rd = (self.rd + 1) % self.s;
            self.wp = (self.wp + 1) % self.cap;
            self.n += 1;
        }
    }
}

/// Shorten the record `off .. off + len` of a packed ring of `cap` samples
/// (a multiple of BLK) at `p` to at most `ncap` samples (as one) from its
/// sample `from` on, and move it to the ring's start, in place: (samples
/// skipped, new length). The first slot kept is a block's (up to BLK - 1
/// more are skipped).
///
/// # Safety
/// `p` is word-aligned and has cap x 5 / 4 bytes, the caller's.
pub unsafe fn shorten(p: *mut u8, off: usize, len: usize, cap: usize, from: usize, ncap: usize) -> (usize, usize) {
    let from = from.min(len);
    let a = off + from;
    let skip = a.next_multiple_of(BLK) - a + from;
    if skip >= len {
        return (len, 0);
    }
    let k = (off + skip) % cap / BLK * 5;
    let w = p.cast::<u32>();
    let n = cap / BLK * 5;
    // A rotation by k words: three reversals.
    let rev = |a: usize, b: usize| {
        let (mut a, mut b) = (a, b);
        while a + 1 < b {
            b -= 1;
            core::ptr::swap(w.add(a), w.add(b));
            a += 1;
        }
    };
    if k > 0 {
        rev(0, k);
        rev(k, n);
        rev(0, n);
    }
    (skip, (len - skip).min(ncap))
}
