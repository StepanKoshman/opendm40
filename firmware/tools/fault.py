#!/usr/bin/env python3
"""Name the functions of a fault record (src/fault.rs).

    tools/fault.py SYMBOLS 'F1,...'          the answer of DBG:FAULT?
    tools/fault.py SYMBOLS 0805A930 0808CE5C the addresses of Settings >
                                             Device info "Last fault"

SYMBOLS: the ELF of exactly the installed build, or the log of the CI job
that built it ("Build image", the `symbols-b64` line of
tools/size-report.py). Another build's symbols name wrong functions. For a
binary ELF llvm-nm must be in PATH (or $DM40_LLVMBIN).
"""
import base64, bisect, gzip, os, re, subprocess, sys

CFSR = [(25, 'DIVBYZERO'), (24, 'UNALIGNED'), (19, 'NOCP'), (18, 'INVPC'), (17, 'INVSTATE'),
        (16, 'UNDEFINSTR (a panic: index, overflow, unwrap, a hardware wait that never ended)'),
        (13, 'LSPERR'), (12, 'STKERR'), (11, 'UNSTKERR'), (10, 'IMPRECISERR'), (9, 'PRECISERR'), (8, 'IBUSERR'),
        (5, 'MLSPERR'), (4, 'MSTKERR'), (3, 'MUNSTKERR'), (1, 'DACCVIOL'), (0, 'IACCVIOL')]


def load(path):
    data = open(path, 'rb').read()
    if data[:4] == b'\x7fELF':
        nm = os.path.join(os.environ.get('DM40_LLVMBIN', ''), 'llvm-nm')
        out = subprocess.run([nm, '-C', path], capture_output=True, text=True, check=True).stdout
        syms = [l.split(None, 2) for l in out.splitlines()]
        return sorted((int(p[0], 16) & ~1, p[2]) for p in syms if len(p) == 3 and p[1] in 'tT')
    m = re.search(rb'symbols-b64 (H4sI[A-Za-z0-9+/=]+)', data)
    if not m:
        sys.exit('%s: neither an ELF nor a log with a symbols-b64 line' % path)
    lines = gzip.decompress(base64.b64decode(m.group(1))).decode().splitlines()
    return sorted((int(a, 16), n) for a, n in (l.split(' ', 1) for l in lines))


def views():
    src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '../src/ui.rs')).read()
    body = re.search(r'pub enum View \{(.*?)\n\}', src, re.S).group(1)
    return re.findall(r'^    (\w+),', body, re.M)


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    syms = load(sys.argv[1])
    starts = [a for a, _ in syms]

    def at(a):
        i = bisect.bisect_right(starts, a) - 1
        return '%08X  %s + 0x%x' % (a, syms[i][1], a - syms[i][0]) if i >= 0 else '%08X  ?' % a

    if not sys.argv[2].startswith('F1,'):
        for a in sys.argv[2:]:
            print(at(int(a, 16) & ~1))
        return
    w = [0] + [int(x, 16) for x in sys.argv[2].strip().split(',')[1:]]
    if len(w) != 24:
        sys.exit('%d words, not 23' % (len(w) - 1))
    v = views()
    n = w[1] >> 8 & 0xFF
    exc = w[1] >> 16 & 0x1FF
    print('kind      %s' % {3: 'fault', 46: 'hang (guard.rs: 10 s without a pass of the main loop)'}.get(
        exc, 'exception %d' % exc))
    print('page      %s, uptime %.1f s' % (v[n] if n < len(v) else n, w[9] / 1000))
    print('image     marker word 0 = %08X' % w[10])
    if w[1] >> 31:
        print('stack     the stack pointer %08X was outside the stack: no frame' % w[8])
    print('at        ' + at(w[2] & ~1))
    print('LR        ' + at(w[3] & ~1))
    print('cause     CFSR %08X %s; HFSR %08X; BFAR %08X%s' % (
        w[5], ', '.join(t for b, t in CFSR if w[5] >> b & 1) or '-', w[6], w[7],
        '' if w[5] >> 15 & 1 else ' (MMFAR)' if w[5] >> 7 & 1 else ' (not valid)'))
    print('registers r0..r3 %08X %08X %08X %08X  r12 %08X  xPSR %08X  SP %08X' % (*w[11:16], w[4], w[8]))
    print('return addresses on the stack, nearest first (old ones are possible):')
    for a in w[16:24]:
        if a:
            print('          ' + at(a))


main()
