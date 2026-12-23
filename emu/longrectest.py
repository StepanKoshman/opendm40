#!/usr/bin/env python3
"""opendm40's long scope record (firmware/src/scope_fast.rs, recmem.rs) in
the emulator: its length and that not a sample is missing or doubled.

  cd firmware && ./build.sh
  emu/longrectest.py --app firmware/target/native/thumbv7em-none-eabihf/release/opendm40

The input is a sine of a known frequency, so every record is compared with
the sine fitted to it: a seam, a lost or repeated block of 16 samples or
foreign bytes stand out by many codes.

  * SINGle, DIGitize and a STOP of the running scope from 50 MS/s (20 us/div)
    to 50 kS/s (50 ms/div), with the comparator trigger and without
    (DBG:HWTRIG:ENABLE): the record's length, the trigger point on the level;
  * a recording started (LOG:CSV ON) with a long record stopped: the record
    is shortened around its trigger point, still the sine; a SINGle during
    the recording has the length that is left, all of it again after; the
    recorded file reads back whole;
  * the same with the DMM channel (CH2) switched on and off, and the digital
    phosphor (Persist DPO), on the scope page;
  * --mix N: N random steps (timebase, RUN / STOP / SINGle, recording, CH2,
    persistence) with every stopped record checked.
Run it alone: with other work on the host the emulator's time jumps, the
packing interrupt then sees itself lapped (DBG:HWTRIG:STAT? laps) and the
record falls back to 65 520 samples.
Exit status 0 = all passed.
"""
import argparse
import os
import random
import shutil
import struct
import subprocess
import sys
import time

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--app', required=True, help='opendm40 native ELF')
ap.add_argument('--port', type=int, default=None, help='USB/IP port (default: run.free_port)')
ap.add_argument('--mips', default='200')
ap.add_argument('--hz', type=float, default=10_000.0)
ap.add_argument('--only', default='', help='sections: len,rec,page,mix (default: all)')
ap.add_argument('--fast-only', action='store_true', help='len: 50 .. 5 MS/s only')
ap.add_argument('--mix', type=int, default=40)
ap.add_argument('--seed', type=int, default=1)
A = ap.parse_args()
sys.path.insert(0, HERE)
import run  # noqa: E402
if A.port is None:
    A.port = run.free_port()
os.environ['USBIP_PORT'] = str(A.port)
import usbip_client as uc  # noqa: E402

FAIL = []


def check(ok, what):
    print('  %s %s' % ('ok  ' if ok else 'FAIL', what), flush=True)
    if not ok:
        FAIL.append(what)
    return ok


# recmem.rs: samples below each part, the staging rings of scope_fast.rs.
CAP = 47 * 1024
FIFO_AT, STORE_AT, RING_AT = CAP + 4096, CAP + 8192, CAP + 12288
ALL = RING_AT + 8192
DPO_K = 14 * 1024


def ring(top, fs):
    """The ring's samples of a long record in `top` slots."""
    if fs > 25e6:
        return min(top, 65520)
    return (top - (4096 if fs > 12.5e6 else 2048)) * 2 // 20 * 16


OUT = os.path.join(HERE, 'out')
os.makedirs(OUT, exist_ok=True)
tag = 'longrec-%d-%d' % (A.port, os.getpid())
log = os.path.join(OUT, '%s.log' % tag)
disk = os.path.join(OUT, tag + '.disk.bin')
shutil.copy(run.DISK_SRC, disk)
cmd = [sys.executable, os.path.join(HERE, 'run.py'), 'fwrs', '--mips', A.mips, '--app', A.app,
       '--usbip', '0.01', '--usbip-port', str(A.port), '--run-for', '6000', '--name', tag, '--log', log,
       '--disk', disk, '--trig-map', '--scope', 'sine,%g,1.2' % A.hz]
emu = subprocess.Popen(cmd, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT, start_new_session=True)


def block(b):
    d = int(b[1:2])
    n = int(b[2:2 + d]) if d else 0
    return b[2 + d:2 + d + n]


class T:
    def __init__(self, u):
        self.u = u

    def w(self, line):
        self.u.write(line)

    def raw(self, line, maxlen=4096, timeout=30):
        self.u.write(line)
        return self.u.read(maxlen=maxlen, timeout=timeout)

    def q(self, line):
        return self.raw(line).decode(errors='replace').strip()

    def vt(self):
        return int(self.q('DBG:PING?').split(',')[0]) / 1000.0

    def wait(self, s):
        v = self.vt()
        while self.vt() < v + s:
            time.sleep(0.02)

    def stopped(self, s=8, wall=600):
        t0, v0 = time.time(), self.vt()
        while time.time() - t0 < wall and self.vt() - v0 < s:
            if self.q('TRIG:STAT?') == 'STOP':
                return True
            time.sleep(0.05)
        return False

    def tap(self, x, y, s=0.4):
        self.w('DBG:TAP %d,%d' % (x, y))
        self.wait(s)

    def key(self, n, s=0.4):
        self.w('DBG:KEY %d' % n)
        self.wait(s)


def connect():
    for _ in range(150):
        try:
            return T(uc.Usbtmc(uc.Dev('1-0')))
        except Exception:
            time.sleep(2)
    sys.exit('longrectest: no USB/IP device on port %d' % A.port)


def record(t):
    """The stopped record: codes, sample rate, trigger index."""
    f = t.q('WAV:PRE?').split(',')
    n, dx, x0 = int(f[2]), float(f[4]), float(f[5])
    d = block(t.raw('WAV:DATA?', maxlen=1 << 20, timeout=240)) if n else b''
    c = np.frombuffer(d, dtype='<u2').astype(float)
    return c, 1 / dx if dx else 0.0, round(-x0 / dx) if dx else -1


def fit(c, fs):
    """Largest distance (codes) of the record from the best sine of A.hz."""
    i = np.arange(len(c))
    p = 2 * np.pi * A.hz / fs * i
    m = np.stack([np.sin(p), np.cos(p), np.ones(len(c))], 1)
    k, *_ = np.linalg.lstsq(m, c, rcond=None)
    r = np.abs(c - m @ k)
    return r.max(), int(r.argmax()), np.hypot(k[0], k[1])


def look(t, what, want, slack=2200, trig=True, least=None):
    """The stopped record: `want` samples less at most `slack`, the sine."""
    c, fs, i0 = record(t)
    n = len(c)
    if n < 100:
        return check(False, '%s: %d samples' % (what, n))
    # (A comparator record's first two samples are held: scope.rs HEAD_HW.)
    e, at, amp = fit(c[2:], fs)
    lo = want - slack if least is None else least
    ok = lo <= n <= want and e < 2.0 and amp > 60
    s = ''
    if trig:
        # The level is 0 V = the sine's middle; one sample's step around it.
        mid = (c.max() + c.min()) / 2
        step = 2 * np.pi * A.hz / fs * amp + 6
        ok = ok and 2 <= i0 < n - 2 and abs(c[i0] - mid) < step
        s = ', trigger at %d (%+.0f codes)' % (i0, c[i0] - mid if 0 <= i0 < n else 9999)
    return check(ok, '%s: %d samples (%d..%d) at %g S/s, off the sine by %.1f codes at most (sample %d)%s'
                 % (what, n, lo, want, fs, e, at, s))


def capture(t, how):
    t.w({'sing': 'SING', 'dig': 'DIG', 'stop': 'STOP'}[how])
    return t.stopped()


def lengths(t):
    for hw in (0, 1):
        t.w('DBG:HWTRIG:ENABLE %d' % hw)
        for tb, fs in ((20e-6, 50e6), (100e-6, 25e6), (200e-6, 12.5e6), (500e-6, 5e6), (1e-3, 2.5e6), (2e-3, 1.25e6),
                       (5e-3, 5e5), (10e-3, 2.5e5), (20e-3, 1.25e5), (50e-3, 5e4))[:4 if A.fast_only else None]:
            for how in ('sing', 'dig', 'stop'):
                t.w('TRIG:SWE AUTO')
                t.w('TIM:SCAL %g' % tb)
                t.w('RUN')
                t.wait(0.3 + 12 * tb)
                ok = capture(t, how)
                r = ring(ALL, fs)
                if fs == 5e4:
                    r = 65520 if how != 'stop' else 50000
                elif how == 'stop':
                    r = min(r, int(125 * 400 // 2 + fs / 2))
                nm = '%g us/div, %s, comparator %s' % (tb * 1e6, how, 'on' if hw else 'off')
                if check(ok, nm + ': stopped'):
                    if hw and fs > 5e5:
                        hits = int(t.q('DBG:HWTRIG:STAT?').split(',')[0])
                        nm += ' (%d hits)' % hits
                    look(t, nm, r + 900 if r in (65520, 50000) or how == 'stop' and fs < 2e5 else r)
    t.w('TRIG:SWE AUTO')


def files(t):
    cat = t.q('MMEM:CAT?')
    return {f.split(',')[0]: int(f.split(',')[2]) for f in cat.split('"')[1::2] if f.upper().startswith('LOG')}


def file_check(t, what):
    """The newest LOGnnn.DLG decodes (firmware/tools/dlog.py: every block's
    CRC) into rising times."""
    sys.path.insert(0, os.path.join(ROOT, 'firmware', 'tools'))
    import dlog  # noqa: E402
    f = files(t)
    if not check(bool(f), what + ': a file'):
        return
    name = max(f)
    d = bytearray()
    while len(d) < f[name]:
        b = block(t.raw('MMEM:DATA? "%s",%d,4000' % (name, len(d)), timeout=60))
        if not b:
            break
        d += b
    err = []
    text, _ = dlog.decode(bytes(d), err)
    ts = [float(r.split(',')[0]) for r in text.splitlines() if r[:1].isdigit()]
    ok = len(d) == f[name] and not err and len(ts) > 2 and all(a < b for a, b in zip(ts, ts[1:]))
    check(ok, '%s: %s, %d bytes, %d rows %s' % (what, name, len(d), len(ts), err))


def rec_on(t, on):
    t.w('LOG:CSV %s' % ('ON' if on else 'OFF'))
    v = t.vt()
    while t.vt() < v + 8:
        s = int(t.q('LOG:CSV?').split(',')[0])
        if (s == 1) == on and s != 2:
            return s
        time.sleep(0.05)
    return -1


def reading(t):
    """A DMM reading (a recording needs one: its function and unit)."""
    v = t.vt()
    while t.vt() < v + 8:
        try:
            if abs(float(t.q('READ?'))) < 1e30:
                break
        except ValueError:
            pass
    t.w('*CLS')


def recording(t):
    reading(t)
    t.w('TIM:SCAL 1e-3')
    t.w('RUN')
    t.wait(0.4)
    check(capture(t, 'sing'), 'SINGle before a recording')
    fs = 2.5e6
    look(t, 'before the recording', ring(ALL, fs))
    s = rec_on(t, True)
    check(s == 1, 'recording runs (state %d)' % s)
    look(t, 'shortened by the recording', FIFO_AT * 2 // 20 * 16, slack=20)
    t.w('RUN')
    t.wait(0.5)
    check(capture(t, 'sing'), 'SINGle during the recording')
    look(t, 'during the recording', ring(FIFO_AT, fs))
    t.w('TIM:SCAL 20e-6')
    t.w('RUN')
    t.wait(0.5)
    check(capture(t, 'sing'), 'SINGle during the recording, 50 MS/s')
    look(t, 'during the recording, 50 MS/s', ring(FIFO_AT, 50e6))
    t.w('TIM:SCAL 1e-3')
    t.wait(2.0)
    s = rec_on(t, False)
    check(s == 3, 'recording saved (state %d)' % s)
    file_check(t, 'the recorded file')
    t.w('RUN')
    t.wait(0.5)
    check(capture(t, 'sing'), 'SINGle after the recording')
    look(t, 'after the recording', ring(ALL, fs))
    # A recording started while a capture waits for its trigger.
    for lev in (3, 0):
        t.w('TRIG:LEV %g' % lev)
        t.w('SING')
        t.wait(0.3)
        if lev == 3:
            check(t.q('TRIG:STAT?') != 'STOP', 'SINGle waits (level above the sine)')
            check(rec_on(t, True) == 1, 'recording started under a waiting capture')
        else:
            check(t.stopped(), 'the waiting capture triggers')
            look(t, 'capture that gave the FIFO back', ring(FIFO_AT, fs))
    t.wait(1.5)
    check(rec_on(t, False) == 3, 'recording saved')
    file_check(t, 'the second file')
    t.w('TRIG:SWE AUTO')


def save(t):
    """MF > Settings > Save CSV of the long record: the file's rows are the
    record's samples; a recording asked for meanwhile does not start (it
    would shorten the record under the writer)."""
    sys.path.insert(0, os.path.join(ROOT, 'firmware', 'tools'))
    import dlog  # noqa: E402
    c, _, _ = record(t)
    p = [float(x) for x in t.q('WAV:PRE?').split(',')]
    reading(t)

    def scop():
        cat = t.q('MMEM:CAT?')
        return {f.split(',')[0]: int(f.split(',')[2]) for f in cat.split('"')[1::2] if f.upper().startswith('SCOP')}
    old = scop()
    t.key(3)
    t.tap(330, 40)
    t.w('DBG:TAP 154,93')
    t.wait(0.05)
    t.w('LOG:CSV ON')
    on = int(t.q('LOG:CSV?').split(',')[0])
    check(on == 0, 'no recording under a scope save (state %d)' % on)
    v, new = t.vt(), {}
    while t.vt() < v + 60 and not new:
        t.wait(0.5)
        t.w('*CLS')
        new = {k: z for k, z in scop().items() if k not in old}
    t.w('*CLS')
    if not check(len(new) == 1, 'Save CSV of the long record: %s' % new):
        return
    name, size = next(iter(new.items()))
    d = bytearray()
    while len(d) < size:
        b = block(t.raw('MMEM:DATA? "%s",%d,4000' % (name, len(d)), timeout=60))
        if not b:
            break
        d += b
    err = []
    text, _ = dlog.decode(bytes(d), err)
    got = np.array([float(r.split(',')[1]) for r in text.splitlines() if r[:1] in '+-'])
    ok = not err and len(got) == len(c) and np.abs(got - (p[8] + p[7] * c)).max() < 0.003
    check(ok, '%s: %d bytes, %d rows, the record sample by sample %s' % (name, size, len(got), err))


def page(t):
    t.w('RUN')
    t.key(0)
    t.tap(341, 107, 1.2)
    check(t.q('DBG:VIEW?').startswith('Oscilloscope'), 'scope page')
    fs = 2.5e6
    t.w('TIM:SCAL 1e-3')

    def sing(what, want):
        t.w('RUN')
        t.wait(0.8)
        check(capture(t, 'sing'), what + ': SINGle')
        look(t, what, want)
        t.w('RUN')
        t.wait(0.6)
        check(capture(t, 'stop'), what + ': STOP')
        look(t, what + ', STOP', want)
        t.w('TRIG:SWE AUTO')

    sing('page, no loans', ring(ALL, fs))
    save(t)
    display(t, 153, 137)  # Persist DPO
    sing('phosphor', ring(ALL - DPO_K, fs))
    display(t, 46, 245)   # CH2 On
    sing('phosphor + CH2', ring(STORE_AT - DPO_K, fs))
    display(t, 30, 137)   # Persist off
    sing('CH2', ring(STORE_AT, fs))
    display(t, 90, 245)   # CH2 Off
    sing('all given back', ring(ALL, fs))
    # CH2 on with a long record stopped.
    display(t, 46, 245)
    t.wait(1.0)
    look(t, 'shortened by CH2', STORE_AT * 2 // 20 * 16, slack=20)
    display(t, 90, 245)


def display(t, x, y):
    t.key(3)             # MF
    t.tap(134, 40)       # Display tab
    t.tap(x, y, 0.5)
    t.key(3, 0.5)


def mix(t):
    reading(t)
    r = random.Random(A.seed)
    rec = ch2 = False
    tbs = (20e-6, 100e-6, 200e-6, 500e-6, 1e-3, 5e-3, 10e-3, 20e-3)
    for k in range(A.mix):
        a = r.choice(('tb', 'run', 'stop', 'sing', 'stop', 'sing', 'rec', 'ch2', 'per'))
        if a == 'tb':
            t.w('TIM:SCAL %g' % r.choice(tbs))
        elif a == 'run':
            t.w('RUN')
        elif a in ('stop', 'sing'):
            t.w('TRIG:SWE AUTO')
            t.w('RUN')
            t.wait(r.choice((0.02, 0.2, 0.5)))
            if check(capture(t, a), 'mix %d: %s' % (k, a)):
                look(t, 'mix %d: %s, recording %d, CH2 %d' % (k, a, rec, ch2), ALL * 2, trig=False, least=25000)
        elif a == 'rec':
            rec = not rec
            s = rec_on(t, rec)
            check(s in (1, 3), 'mix %d: recording %s (state %d)' % (k, 'on' if rec else 'off', s))
        elif a == 'ch2':
            ch2 = not ch2 and not rec
            display(t, 46 if ch2 else 90, 245)
        else:
            display(t, r.choice((30, 153)), 137)
        t.wait(r.choice((0.0, 0.1, 0.4)))
        if t.q('TRIG:STAT?') == 'STOP':
            look(t, 'mix %d: after %s' % (k, a), ALL * 2, trig=False, least=25000)
    if rec:
        check(rec_on(t, False) == 3, 'mix: recording saved')
    if files(t):
        file_check(t, 'mix')


try:
    t = connect()
    print('*IDN?', t.q('*IDN?'), flush=True)
    for c in ('*CLS', 'CHAN1:COUP DC', 'CHAN1:SCAL 0.2', 'CHAN1:OFFS 0', 'TIM:SCAL 1e-3', 'TRIG:SWE AUTO',
              'TRIG:SLOP POS', 'TRIG:LEV 0', 'WAV:POIN MAX', 'WAV:FORM WORD', 'RUN'):
        t.w(c)
    t.wait(1.0)
    sec = A.only.split(',') if A.only else ['len', 'rec', 'page', 'mix']
    if 'len' in sec:
        lengths(t)
    if 'rec' in sec:
        recording(t)
    if 'page' in sec:
        page(t)
    if 'mix' in sec:
        if 'page' not in sec:
            t.key(0)
            t.tap(341, 107, 1.2)
        mix(t)
    e = t.q('SYST:ERR?')
    check(e.startswith('0,'), 'no error left (%s)' % e)
    f = t.q('DBG:HWTRIG:STAT?').split(',')
    check(len(f) == 8 and f[6] == '0', 'the DMA never lapped the packing (worst use of its time %s %%)' % f[-1])
finally:
    try:
        os.killpg(emu.pid, 15)
    except Exception:
        pass
    emu.wait()
    if not FAIL:
        os.remove(disk)

print('FAIL: %d checks' % len(FAIL) if FAIL else 'PASS')
sys.exit(1 if FAIL else 0)
