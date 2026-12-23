//! Cortex-M4 kernels for the few loops the CPU time goes to (emu/pcprof.py,
//! 2026-12-22: on the scope page the packed codes' scan / unpack / pack, the
//! column compare and memcpy / memset were half of it). The image is built for
//! size (opt-level "z": one word per turn, two branches); these are the same
//! operations with load / store multiple and the DSP instructions.
//!
//! memcpy / memset / memclr replace compiler_builtins' weak symbols, so every
//! copy in the image uses them. Unaligned words are read only outside
//! 0x40000000..0x5FFFFFFF (Device memory: an unaligned access faults there).
//!
//! Host builds use the plain versions below; emu/kernelstest.py runs the asm of
//! the built image in Unicorn against the same definitions.

#[cfg(target_os = "none")]
core::arch::global_asm!(
    r#"
    .syntax unified

    /* void *memcpy(dst, src, n); __aeabi_memcpy*(dst, src, n) */
    .section .text.arm_memcpy, "ax", %progbits
    .balign 4
    .thumb_func
    .global memcpy
memcpy:
    push  {{r0, lr}}
    bl    __aeabi_memcpy
    pop   {{r0, pc}}
    .thumb_func
    .global __aeabi_memcpy
__aeabi_memcpy:
    orr   r3, r0, r1
    lsls  r3, r3, #30
    bne   10f
    .thumb_func
    .global __aeabi_memcpy4
__aeabi_memcpy4:
    .thumb_func
    .global __aeabi_memcpy8
__aeabi_memcpy8:
    subs  r2, #32
    blo   2f
    push  {{r4-r10}}
1:  ldmia r1!, {{r3-r10}}
    subs  r2, #32
    stmia r0!, {{r3-r10}}
    bhs   1b
    pop   {{r4-r10}}
2:  adds  r2, #28            /* n - 4; carry: n >= 4 */
    blo   4f
3:  ldr   r3, [r1], #4
    subs  r2, #4
    str   r3, [r0], #4
    bhs   3b
4:  lsls  r2, r2, #31        /* bit 1 -> C, bit 0 -> N (n - 4 has n's) */
    itt   cs
    ldrhcs r3, [r1], #2
    strhcs r3, [r0], #2
    itt   mi
    ldrbmi r3, [r1]
    strbmi r3, [r0]
    bx    lr
10: cmp   r2, #8
    blo   15f
11: tst   r0, #3             /* the destination to a word */
    beq   12f
    ldrb  r3, [r1], #1
    subs  r2, #1
    strb  r3, [r0], #1
    b     11b
12: tst   r1, #3
    beq   __aeabi_memcpy4
    lsrs  r3, r1, #29
    cmp   r3, #2
    beq   15f                /* Device memory: bytes */
    subs  r2, #16
    blo   14f
    push  {{r4, r5}}
13: ldr   r3, [r1]
    ldr   r4, [r1, #4]
    ldr   r5, [r1, #8]
    ldr   r12, [r1, #12]
    adds  r1, #16
    subs  r2, #16
    stmia r0!, {{r3, r4, r5, r12}}
    bhs   13b
    pop   {{r4, r5}}
14: adds  r2, #12
    bhs   3b
    b     4b
15: cbz   r2, 17f
16: ldrb  r3, [r1], #1
    subs  r2, #1
    strb  r3, [r0], #1
    bne   16b
17: bx    lr

    /* void *memset(dst, c, n); __aeabi_memset*(dst, n, c); memclr(dst, n) */
    .section .text.arm_memset, "ax", %progbits
    .balign 4
    .thumb_func
    .global memset
memset:
    push  {{r0, lr}}
    mov   r3, r1
    mov   r1, r2
    mov   r2, r3
    bl    __aeabi_memset
    pop   {{r0, pc}}
    .thumb_func
    .global __aeabi_memclr
__aeabi_memclr:
    .thumb_func
    .global __aeabi_memclr4
__aeabi_memclr4:
    .thumb_func
    .global __aeabi_memclr8
__aeabi_memclr8:
    movs  r2, #0
    .thumb_func
    .global __aeabi_memset
__aeabi_memset:
    .thumb_func
    .global __aeabi_memset4
__aeabi_memset4:
    .thumb_func
    .global __aeabi_memset8
__aeabi_memset8:
    uxtb  r2, r2
    orr   r2, r2, r2, lsl #8
    orr   r2, r2, r2, lsl #16
    cmp   r1, #8
    blo   8f
5:  tst   r0, #3
    beq   6f
    strb  r2, [r0], #1
    subs  r1, #1
    b     5b
6:  subs  r1, #32
    blo   7f
    push  {{r4}}
    mov   r3, r2
    mov   r4, r2
    mov   r12, r2
20: stmia r0!, {{r2, r3, r4, r12}}
    subs  r1, #32
    stmia r0!, {{r2, r3, r4, r12}}
    bhs   20b
    pop   {{r4}}
7:  adds  r1, #28
    blo   22f
21: str   r2, [r0], #4
    subs  r1, #4
    bhs   21b
22: lsls  r1, r1, #31
    it    cs
    strhcs r2, [r0], #2
    it    mi
    strbmi r2, [r0]
    bx    lr
8:  cbz   r1, 24f
23: strb  r2, [r0], #1
    subs  r1, #1
    bne   23b
24: bx    lr

    /* u32 arm_words_eq(const void *a, const void *b, u32 n): n words, any
       alignment (Normal memory) */
    .section .text.arm_words_eq, "ax", %progbits
    .balign 4
    .thumb_func
    .global arm_words_eq
arm_words_eq:
    push  {{r4-r8, lr}}
    subs  r2, #4
    blo   2f
1:  ldr   r3, [r0], #4
    ldr   r4, [r1], #4
    ldr   r5, [r0], #4
    ldr   r6, [r1], #4
    ldr   r7, [r0], #4
    ldr   r8, [r1], #4
    ldr   r12, [r0], #4
    ldr   lr, [r1], #4
    cmp   r3, r4
    ittt  eq
    cmpeq r5, r6
    cmpeq r7, r8
    cmpeq r12, lr
    bne   4f
    subs  r2, #4
    bhs   1b
2:  adds  r2, #4
    beq   5f
3:  ldr   r3, [r0], #4
    ldr   r4, [r1], #4
    cmp   r3, r4
    bne   4f
    subs  r2, #1
    bne   3b
5:  movs  r0, #1
    pop   {{r4-r8, pc}}
4:  movs  r0, #0
    pop   {{r4-r8, pc}}

    /* void arm_scan10(const u8 *p, u32 groups, u32 out[3]): min, max and sum
       of `groups` (> 0) groups of 4 packed codes (5 bytes each), joined with
       the values in out */
    .section .text.arm_scan10, "ax", %progbits
    .balign 4
    .thumb_func
    .global arm_scan10
arm_scan10:
    push  {{r2, r4-r11, lr}}
    ldmia r2, {{r3, r4, r5}}
    orr   r3, r3, r3, lsl #16 /* min, both halves */
    orr   r4, r4, r4, lsl #16 /* max */
    mov   r12, #0
    movt  r12, #0x03FF
    mov   lr, #0x00010001
1:  ldr   r6, [r0], #4
    ldrb  r7, [r0], #1
    and   r8, r12, r6, lsl #6
    bfi   r8, r6, #0, #10    /* code 0 | code 1 << 16 */
    ubfx  r9, r6, #20, #10
    lsrs  r6, r6, #30
    orr   r6, r6, r7, lsl #2
    orr   r9, r9, r6, lsl #16 /* code 2 | code 3 << 16 */
    uqsub16 r10, r3, r8      /* max(min - code, 0), so min -= it */
    sub   r3, r3, r10        /* (not USUB16 + SEL: Renode's GE flags) */
    uqsub16 r10, r8, r4      /* max(code - max, 0) */
    add   r4, r4, r10
    uqsub16 r10, r3, r9
    sub   r3, r3, r10
    uqsub16 r10, r9, r4
    add   r4, r4, r10
    smlad r5, r8, lr, r5
    subs  r1, #1
    smlad r5, r9, lr, r5
    bne   1b
    uxth  r6, r3
    lsrs  r3, r3, #16
    cmp   r3, r6
    it    hi
    movhi r3, r6
    uxth  r6, r4
    lsrs  r4, r4, #16
    cmp   r4, r6
    it    lo
    movlo r4, r6
    pop   {{r2}}
    stmia r2, {{r3, r4, r5}}
    pop   {{r4-r11, pc}}

    /* void arm_unpack10(const u8 *p, u32 groups, u16 *out): groups > 0 */
    .section .text.arm_unpack10, "ax", %progbits
    .balign 4
    .thumb_func
    .global arm_unpack10
arm_unpack10:
    push  {{r4-r7}}
    mov   r12, #0
    movt  r12, #0x03FF
1:  ldr   r3, [r0], #4
    ldrb  r4, [r0], #1
    and   r5, r12, r3, lsl #6
    bfi   r5, r3, #0, #10
    ubfx  r6, r3, #20, #10
    lsrs  r3, r3, #30
    orr   r3, r3, r4, lsl #2
    orr   r6, r6, r3, lsl #16
    subs  r1, #1
    str   r5, [r2], #4
    str   r6, [r2], #4
    bne   1b
    pop   {{r4-r7}}
    bx    lr

    /* void arm_pack10(u8 *p, u32 groups): 4 raw u16 (low 10 bits) at p + 8 g
       to 5 bytes at p + 5 g, in place; groups > 0 */
    .section .text.arm_pack10, "ax", %progbits
    .balign 4
    .thumb_func
    .global arm_pack10
arm_pack10:
    push  {{r4, r5}}
    mov   r2, r0
1:  ldr   r3, [r0], #4
    ldr   r4, [r0], #4
    lsrs  r5, r3, #16        /* code 1 */
    bfi   r3, r5, #10, #10
    bfi   r3, r4, #20, #10   /* code 2 */
    lsrs  r4, r4, #16        /* code 3 */
    bfi   r3, r4, #30, #2
    lsrs  r4, r4, #2
    subs  r1, #1
    str   r3, [r2], #4
    strb  r4, [r2], #1
    bne   1b
    pop   {{r4, r5}}
    bx    lr

    /* void arm_pack16(const u16 *src, u8 *dst, u32 blocks): 16 raw u16 (low 10
       bits) at src + 32 b to 20 bytes at dst + 20 b (word-aligned both);
       blocks > 0. 2.9 cycles a code: the long scope record at 25 MS/s is
       packed while it is captured (packring.rs). Each word of 2 raw codes
       becomes their 20 bits, 8 of those 5 words. Single loads and stores
       (as fast here as ldm / stm): a multiple one holds its SRAM bank for
       the whole burst, and the DMA that latches the ADC at 50 MHz would
       come late: a sample 20..40 ns off its time. */
    .section .text.arm_pack16, "ax", %progbits
    .balign 8
    .thumb_func
    .global arm_pack16
arm_pack16:
    push  {{r4-r11, lr}}
1:  ldr   r3, [r0]
    ldr   r4, [r0, #4]
    ldr   r5, [r0, #8]
    ldr   r6, [r0, #12]
    ldr   r7, [r0, #16]
    ldr   r8, [r0, #20]
    ldr   r9, [r0, #24]
    ldr   r10, [r0, #28]
    adds  r0, #32
    ubfx  r11, r3, #16, #10
    bfi   r3, r11, #10, #22
    ubfx  r11, r4, #16, #10
    bfi   r4, r11, #10, #22
    ubfx  r11, r5, #16, #10
    bfi   r5, r11, #10, #22
    ubfx  r11, r6, #16, #10
    bfi   r6, r11, #10, #22
    ubfx  r11, r7, #16, #10
    bfi   r7, r11, #10, #22
    ubfx  r11, r8, #16, #10
    bfi   r8, r11, #10, #22
    ubfx  r11, r9, #16, #10
    bfi   r9, r11, #10, #22
    ubfx  r11, r10, #16, #10
    bfi   r10, r11, #10, #22
    orr   r3, r3, r4, lsl #20
    lsr   r4, r4, #12
    orr   r4, r4, r5, lsl #8
    orr   r4, r4, r6, lsl #28
    lsr   r5, r6, #4
    orr   r5, r5, r7, lsl #16
    lsr   r6, r7, #16
    orr   r6, r6, r8, lsl #4
    orr   r6, r6, r9, lsl #24
    lsr   r7, r9, #8
    orr   r7, r7, r10, lsl #12
    str   r3, [r1]
    str   r4, [r1, #4]
    str   r5, [r1, #8]
    str   r6, [r1, #12]
    str   r7, [r1, #16]
    adds  r1, #20
    subs  r2, r2, #1
    bne   1b
    pop   {{r4-r11, pc}}
"#
);

#[cfg(target_os = "none")]
extern "C" {
    fn arm_words_eq(a: *const u32, b: *const u32, n: u32) -> u32;
    fn arm_scan10(p: *const u8, groups: u32, out: *mut u32);
    fn arm_unpack10(p: *const u8, groups: u32, out: *mut u16);
    fn arm_pack10(p: *mut u8, groups: u32);
    fn arm_pack16(src: *const u16, dst: *mut u8, blocks: u32);
}

/// `n` words at `a` and `b` are equal (any alignment).
///
/// # Safety
/// Both runs are readable, in Normal memory.
#[inline(always)]
pub unsafe fn words_eq(a: *const u32, b: *const u32, n: usize) -> bool {
    #[cfg(target_os = "none")]
    return arm_words_eq(a, b, n as u32) != 0;
    #[cfg(not(target_os = "none"))]
    (0..n).all(|i| a.add(i).read_unaligned() == b.add(i).read_unaligned())
}

/// Codes of group `p` (4 codes in 5 bytes, pack10.rs).
#[cfg(not(target_os = "none"))]
unsafe fn group(p: *const u8) -> [u16; 4] {
    let w = p.cast::<u32>().read_unaligned();
    let h = p.add(4).read() as u32;
    [(w & 0x3FF) as u16, (w >> 10 & 0x3FF) as u16, (w >> 20 & 0x3FF) as u16, (w >> 30 | h << 2) as u16]
}

/// Join the min, max and sum of `groups` groups at `p` into `m`.
///
/// # Safety
/// 5 x `groups` readable bytes at `p`; the sums fit u32.
#[inline(always)]
pub unsafe fn scan10(p: *const u8, groups: usize, m: &mut [u32; 3]) {
    if groups == 0 {
        return;
    }
    #[cfg(target_os = "none")]
    arm_scan10(p, groups as u32, m.as_mut_ptr());
    #[cfg(not(target_os = "none"))]
    for g in 0..groups {
        for v in group(p.add(5 * g)) {
            *m = [m[0].min(v as u32), m[1].max(v as u32), m[2] + v as u32];
        }
    }
}

/// `groups` groups at `p` to 4 x `groups` codes at `out`.
///
/// # Safety
/// 5 x `groups` readable bytes at `p`, 4 x `groups` writable codes at `out`.
#[inline(always)]
pub unsafe fn unpack10(p: *const u8, groups: usize, out: *mut u16) {
    if groups == 0 {
        return;
    }
    #[cfg(target_os = "none")]
    arm_unpack10(p, groups as u32, out);
    #[cfg(not(target_os = "none"))]
    for g in 0..groups {
        for (k, v) in group(p.add(5 * g)).into_iter().enumerate() {
            out.add(4 * g + k).write(v);
        }
    }
}

/// 4 x `groups` raw codes (u16, the low 10 bits) at `p` packed in place.
///
/// # Safety
/// The caller owns p[..8 x `groups`], word-aligned.
#[inline(always)]
pub unsafe fn pack10(p: *mut u8, groups: usize) {
    if groups == 0 {
        return;
    }
    #[cfg(target_os = "none")]
    arm_pack10(p, groups as u32);
    #[cfg(not(target_os = "none"))]
    for g in 0..groups {
        let a = p.add(8 * g).cast::<u32>().read_unaligned();
        let b = p.add(8 * g + 4).cast::<u32>().read_unaligned();
        let lo = (a & 0x3FF) | ((a >> 16) & 0x3FF) << 10 | (b & 0x3FF) << 20 | (b >> 16) << 30;
        p.add(5 * g).cast::<u32>().write_unaligned(lo);
        p.add(5 * g + 4).write((b >> 18) as u8);
    }
}

/// 16 x `blocks` raw codes (u16, the low 10 bits) at `src` packed to 20 x
/// `blocks` bytes at `dst`.
///
/// # Safety
/// Both runs are the caller's, word-aligned, and do not overlap.
#[inline(always)]
pub unsafe fn pack16(src: *const u16, dst: *mut u8, blocks: usize) {
    if blocks == 0 {
        return;
    }
    #[cfg(target_os = "none")]
    arm_pack16(src, dst, blocks as u32);
    #[cfg(not(target_os = "none"))]
    for g in 0..4 * blocks {
        let c = |i: usize| (src.add(4 * g + i).read() & 0x3FF) as u64;
        let w = c(0) | c(1) << 10 | c(2) << 20 | c(3) << 30;
        for k in 0..5 {
            dst.add(5 * g + k).write((w >> (8 * k)) as u8);
        }
    }
}

/// Two codes (halfwords) at once into a running min `lo` and max `hi`, each
/// lane its own.
#[inline(always)]
pub fn mm2(lo: u32, hi: u32, x: u32) -> (u32, u32) {
    #[cfg(target_os = "none")]
    {
        let (a, b): (u32, u32);
        // SAFETY: registers only.
        unsafe {
            core::arch::asm!(
                "uqsub16 {a}, {lo}, {x}",
                "uqsub16 {b}, {x}, {hi}",
                a = out(reg) a, b = lateout(reg) b, lo = in(reg) lo, hi = in(reg) hi, x = in(reg) x,
                options(pure, nomem, nostack, preserves_flags)
            );
        }
        // No lane borrows or carries: lo >= a, hi + b = max.
        (lo - a, hi + b)
    }
    #[cfg(not(target_os = "none"))]
    {
        let f = |sh: u32| ((lo >> sh & 0xFFFF).min(x >> sh & 0xFFFF) << sh, (hi >> sh & 0xFFFF).max(x >> sh & 0xFFFF) << sh);
        let ((a, c), (b, d)) = (f(0), f(16));
        (a | b, c | d)
    }
}
