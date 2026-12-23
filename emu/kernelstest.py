#!/usr/bin/env python3
"""The asm kernels of the built image (firmware/src/arm.rs) in the Unicorn CPU
emulator against plain Python: random lengths and alignments, the bytes around
the destination, return values, the callee-saved registers and the stack
pointer.

  pip install unicorn pyelftools       (llvm-nm in PATH)
  emu/kernelstest.py firmware/target/native/thumbv7em-none-eabihf/release/opendm40
"""
import random
import struct
import subprocess
import sys

from elftools.elf.elffile import ELFFile
from unicorn import *
from unicorn.arm_const import *

E = sys.argv[1]
R = random.Random(1)
sym = {}
for ln in subprocess.run(['llvm-nm', E], capture_output=True, text=True).stdout.splitlines():
    p = ln.split()
    if len(p) == 3:
        sym[p[2]] = int(p[0], 16)
u = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
u.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M4)
for a, n in ((0x08000000, 0x100000), (0x10000000, 0x10000), (0x20000000, 0x30000), (0x40024000, 0x1000)):
    u.mem_map(a, n)
for s in ELFFile(open(E, 'rb')).iter_segments():
    if s['p_type'] == 'PT_LOAD' and s['p_filesz'] and 0x08000000 <= s['p_paddr'] < 0x08100000:
        u.mem_write(s['p_paddr'], s.data())
SAVED = [UC_ARM_REG_R4, UC_ARM_REG_R5, UC_ARM_REG_R6, UC_ARM_REG_R7, UC_ARM_REG_R8, UC_ARM_REG_R9, UC_ARM_REG_R10, UC_ARM_REG_R11]
SP, RET, A, B = 0x1000F000, 0x08000100, 0x20001000, 0x20008000
insns = [0]
device_unaligned = []
u.hook_add(UC_HOOK_CODE, lambda *_: insns.__setitem__(0, insns[0] + 1))


def access(uc, t, addr, size, val, d):
    if 0x40000000 <= addr < 0x60000000 and addr % size:
        device_unaligned.append((hex(addr), size))


u.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, access)
fails = 0
count = {}


def call(name, *args):
    for i, r in enumerate(SAVED):
        u.reg_write(r, 0xC0DE0000 + i)
    for r, v in zip((UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2), args):
        u.reg_write(r, v)
    u.reg_write(UC_ARM_REG_SP, SP)
    u.reg_write(UC_ARM_REG_LR, RET | 1)
    u.reg_write(UC_ARM_REG_XPSR, 0x01000000)  # Unicorn keeps the IT state of the call before
    insns[0] = 0
    u.emu_start(sym[name] | 1, RET, count=2_000_000)
    ok = u.reg_read(UC_ARM_REG_PC) == RET and u.reg_read(UC_ARM_REG_SP) == SP
    check(name + ' registers', ok and all(u.reg_read(r) == 0xC0DE0000 + i for i, r in enumerate(SAVED)))
    return u.reg_read(UC_ARM_REG_R0)


def check(what, ok):
    global fails
    count[what] = count.get(what, 0) + 1
    if not ok:
        fails += 1
        if fails < 20:
            print('FAIL', what)


def rnd(n):
    return bytes(R.getrandbits(8) for _ in range(n))


for k in range(3000):
    n = R.choice([R.randrange(40), R.randrange(300)])
    src, dst = A + R.randrange(8), B + R.randrange(8)
    if k % 5 == 0:
        src = 0x40024100 + R.randrange(8)
    name = R.choice(['memcpy', '__aeabi_memcpy'])
    if k % 4 == 0:
        src, dst, name = src & ~3, dst & ~3, R.choice(['__aeabi_memcpy4', '__aeabi_memcpy8'])
    d, around = rnd(n), rnd(n + 32)
    u.mem_write(src, d)
    u.mem_write(dst - 16, around)
    r = call(name, dst, src, n)
    check(name, u.mem_read(dst - 16, n + 32) == around[:16] + d + around[16 + n:])
    if name == 'memcpy':
        check('memcpy returns dst', r == dst)
    c = R.randrange(256)
    name = R.choice(['memset', '__aeabi_memset', '__aeabi_memclr'])
    if k % 4 == 0:
        name = R.choice(['__aeabi_memset4', '__aeabi_memclr8'])
    u.mem_write(dst - 16, around)
    if name == 'memset':
        check('memset returns dst', call(name, dst, c | 0x5500, n) == dst)
    elif 'clr' in name:
        c = 0
        call(name, dst, n, 0xFFFFFFFF)
    else:
        call(name, dst, n, c | 0xAA00)
    check(name, u.mem_read(dst - 16, n + 32) == around[:16] + bytes([c]) * n + around[16 + n:])
check('no unaligned access to Device memory', not device_unaligned)
for k in range(1500):
    n = R.choice([0, 1, 2, 3, 4, 5, 7, 8, 9, 389, R.randrange(100)])
    a, b = A + 2 * R.randrange(2), B + 2 * R.randrange(2)
    d = bytearray(rnd(4 * n))
    u.mem_write(a, bytes(d))
    same = R.random() < 0.4 or n == 0
    if not same:
        d[R.randrange(4 * n)] ^= 1 << R.randrange(8)
    u.mem_write(b, bytes(d))
    check('arm_words_eq', call('arm_words_eq', a, b, n) == same)
for k in range(1500):
    g = R.choice([1, 2, 3, 16, R.randrange(1, 120)])
    top = R.choice([1024, 1024, 4, 1])
    codes = [R.randrange(top) if R.random() < 0.9 else R.randrange(1024) for _ in range(4 * g)]
    # pack10: the raw halfwords carry other port bits above the code.
    raw = b''.join(struct.pack('<H', v | R.randrange(64) << 10) for v in codes)
    u.mem_write(A, raw + b'\x5A' * 8)
    call('arm_pack10', A, g)
    bits = sum(v << (10 * i) for i, v in enumerate(codes)).to_bytes(5 * g, 'little')
    check('arm_pack10', u.mem_read(A, 5 * g) == bits and u.mem_read(A + 8 * g, 8) == b'\x5A' * 8)
    p, o = A + R.randrange(4), B + 2 * R.randrange(2)
    u.mem_write(p, bits)
    u.mem_write(o - 4, b'\x77' * (8 * g + 8))
    call('arm_unpack10', p, g, o)
    check('arm_unpack10', u.mem_read(o - 4, 8 * g + 8) == b'\x77' * 4 + struct.pack('<%dH' % len(codes), *codes) + b'\x77' * 4)
    m = R.choice([(0xFFFF, 0, 0), (R.randrange(1024), R.randrange(1024), R.randrange(1 << 20))])
    u.mem_write(B, struct.pack('<3I', *m))
    call('arm_scan10', p, g, B)
    check('arm_scan10', struct.unpack('<3I', u.mem_read(B, 12)) == (min(codes + [m[0]]), max(codes + [m[1]]), m[2] + sum(codes)))
for n, c in sorted(count.items()):
    print('%-40s %d' % (n, c))
for name, args, per in (('__aeabi_memcpy4', (B, A, 1024), 256), ('__aeabi_memclr4', (B, 1024), 256),
                        ('arm_words_eq', (A, A, 388), 388), ('arm_scan10', (A, 256, B), 1024),
                        ('arm_unpack10', (A, 256, B), 1024), ('arm_pack10', (A, 256), 1024)):
    call(name, *args)
    print('%-18s %.2f instructions per %s' % (name, insns[0] / per, 'word' if per in (256, 388) else 'code'))
print('PASS' if not fails else '%d FAILED' % fails)
sys.exit(1 if fails else 0)
