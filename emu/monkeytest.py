#!/usr/bin/env python3
"""opendm40 random input ("monkey") soak: seeded random taps, side keys,
drags, view swipes and SCPI commands (edge values included) across every
page, menu and dialog, with health checks between them. Optional tool, not
in CI.

  cd firmware && ./build.sh --features mute
  emu/monkeytest.py --app firmware/target/native/thumbv7em-none-eabihf/release/opendm40 \
      --seed 1 --minutes 20

Inputs go over USBTMC: DBG:TAP, DBG:KEY 0..3[,hold], DBG:DRAG, DBG:SWIPE L/R
and plain SCPI. Never sent: the power key, DBG:SWIPE D,2 (power off),
DBG:RELEASE / RESET / UPDATE / UPLOAD. The automatic power-off is pushed out
with DBG:IDLE after every boot.

Checks:
  - every --ping steps: DBG:PING? answers within --timeout s and the uptime
    only grows (a drop = the firmware restarted: a panic or a watchdog);
  - every --home steps: MENU (up to 4 presses) reaches the main menu, and
    the Multimeter tile opens the multimeter (a stuck page otherwise);
    then the error queue drained (random SCPI fills it; not checked);
  - the Renode log's "fwdgt: timeout" lines (watchdog resets);
  - the deepest stack use (DBG:BOOT? STACK, the paint high-water mark),
    sampled at every home check and printed at the end.
A failure prints the last --tail inputs (with the firmware uptime) and the
seed (a stuck page also a screenshot in emu/out/) and exits 1 (--keep-going: logs it and
goes on). Every input is also logged to emu/out/monkey-<port>.log. Exit
status 0 = PASS.

The seed fixes the input sequence, not its timing (the inputs are paced in
wall time): cut a finding down to a short scripted repro before filing it.
"""
import argparse
import os
import random
import re
import struct
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
OUT = os.path.join(HERE, 'out')
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--app', required=True, help='opendm40 native ELF')
ap.add_argument('--port', type=int, default=None, help='USB/IP port (default: a free one)')
ap.add_argument('--seed', type=int, default=1)
ap.add_argument('--minutes', type=float, default=20, help='virtual run time of the inputs (default 20)')
ap.add_argument('--steps', type=int, default=0, help='stop after this many inputs (0 = by time)')
ap.add_argument('--ping', type=int, default=10, help='uptime check every N inputs (default 10)')
ap.add_argument('--home', type=int, default=60, help='MENU / main menu check every N inputs (default 60)')
ap.add_argument('--timeout', type=float, default=15, help='a reply later than this (wall s) = a hang (default 15)')
ap.add_argument('--scpi', type=float, default=0.25, help='share of SCPI commands among the inputs (default 0.25)')
ap.add_argument('--tour', type=float, default=0.03, help='chance per input to go to a page of TOUR (default 0.03)')
ap.add_argument('--no-mips', action='store_true', help='default CPU speed instead of --fast')
ap.add_argument('--disk', help='SPI disk image (copied first; default: a copy of emu/out/disk.bin, the working copy '
                'run.py makes from the MSC dump)')
ap.add_argument('--keep-going', action='store_true', help='log a failure and go on')
ap.add_argument('--tail', type=int, default=25, help='inputs printed before a failure (default 25)')
A = ap.parse_args()
sys.path.insert(0, HERE)
import run  # noqa: E402
import bootinfo  # noqa: E402
A.port = A.port or run.free_port()
os.environ['USBIP_PORT'] = str(A.port)
import usbip_client as uc  # noqa: E402

R = random.Random(A.seed)
os.makedirs(OUT, exist_ok=True)
name = 'monkey-%d' % A.port
LOG = open(os.path.join(OUT, name + '.log'), 'w')
HIST = []
FAILS = []

# ---- the inputs -------------------------------------------------------------

# Numbers for SCPI arguments: ordinary, zero, negative, tiny, huge, the SCPI
# "no value" 9.9E37, words.
EDGE = ['0', '-0', '1', '-1', '0.5', '1E-9', '-1E-9', '1E9', '-1E9', '1E20', '-1E20', '9.9E37', '-9.9E37',
        '3.4E38', '1E39', '65535', '65536', '4294967296', 'MIN', 'MAX', 'DEF', 'AUTO', 'ON', 'OFF', '', 'X',
        '1,2', '1e', '.', '-', '+', '1.5E+3', '#H10']
VALUED = [  # SCPI headers that take a number
    'CONF:VOLT', 'CONF:VOLT:AC', 'CONF:CURR', 'CONF:RES', 'CONF:POW', 'VOLT:RANG', 'CURR:RANG', 'RES:RANG',
    'VOLT:RES', 'RES:RES', 'CALC:LIM:LOW', 'CALC:LIM:UPP', 'TEMP:OFFS', 'TEMP:NTC', 'SYST:BEEP:VOL',
    'POW:VOLT:RANG', 'POW:CURR:RANG', 'POW:BURD', 'POW:LIM', 'POW:PHAS', 'TIM:SCAL', 'CHAN1:SCAL', 'CHAN1:OFFS',
    'TRIG:LEV', 'WAV:POIN', 'SOUR:FREQ', 'SOUR:VOLT', 'SOUR:VOLT:OFFS', 'SOUR:FUNC:SQU:DCYC',
    'SYST:ALER:ENAB', 'DBG:IDLE 86400000;:DBG:PINCH']
PLAIN = [  # SCPI commands and queries without a free number
    'CONF:VOLT:DC', 'CONF:VOLT:AC', 'CONF:VOLT:ACDC', 'CONF:VOLT:AUTO', 'CONF:CURR:DC', 'CONF:CURR:AC',
    'CONF:CURR:AUTO', 'CONF:RES', 'CONF:CONT', 'CONF:DIOD', 'CONF:CAP', 'CONF:FREQ', 'CONF:TEMP', 'CONF:TEMP PT100',
    'CONF:TEMP TCK', 'CONF:POW', 'CONF?', 'READ?', 'FETC?', 'MEAS:VOLT?', 'MEAS:RES?', 'MEAS:CAP?', 'MEAS:FREQ?',
    'MEAS:TEMP?', 'MEAS:POW?', 'FETC:POW:ALL?', 'FUNC?', 'RATE FAST', 'RATE MED', 'RATE SLOW', 'RATE?',
    'VOLT:RANG:AUTO ON', 'VOLT:RANG:AUTO OFF', 'VOLT:RANG:AUTO ONCE', 'CALC:AVER:STAT ON', 'CALC:AVER:STAT OFF',
    'CALC:AVER:CLE', 'CALC:AVER?', 'CALC:LIM:STAT ON', 'CALC:LIM:STAT OFF', 'CALC:LIM:CLE', 'CALC:LIM:FAIL?',
    'CALC:AHOL ON', 'CALC:AHOL OFF', 'CALC:SMO ON', 'CALC:SMO OFF', 'DISP:BURD ON', 'DISP:BURD OFF',
    'RUN', 'STOP', 'SING', 'DIG', 'TRIG:STAT?', 'TRIG:SWE AUTO', 'TRIG:SWE NORM', 'TRIG:SLOP NEG', 'TRIG:SLOP POS',
    'CHAN1:COUP AC', 'CHAN1:COUP DC', 'ACQ:SRAT?', 'SCOP:MEAS:VPP?', 'SCOP:MEAS:FREQ?', 'WAV:PRE?', 'WAV:DATA?',
    'WAV:FORM WORD', 'WAV:FORM BYTE', 'SOUR:FUNC SIN', 'SOUR:FUNC SQU', 'SOUR:FUNC TRI', 'SOUR:FUNC RAMP',
    'SOUR:VOLT:OFFS AUTO', 'OUTP ON', 'OUTP OFF', 'OUTP?', 'SYST:RAIL BOTH', 'SYST:RAIL AUTO', 'SYST:RAIL:STAT?',
    'SYST:ALER?', 'SYST:TEMP?', 'SYST:FUSE:TEST', 'SYST:FUSE?', 'UNIT:TEMP F', 'UNIT:TEMP C', 'POW:ENER:RES',
    'POW:METH ALT', 'POW:METH SIM', 'POW:COUP AC', 'POW:COUP DC', 'LOG:STAT?', 'LOG:STAT ON', 'LOG:STAT OFF',
    'LOG:CSV ON', 'LOG:CSV OFF', 'LOG:CSV?', 'LOG:DATA?',
    'LOG:COUN?', 'MMEM:CAT?', '*IDN?', '*CLS', '*RST', '*OPC?', 'SYST:ERR?', 'DBG:VIEW?', 'DBG:READ?', 'DBG:PROF?',
    'DBG:HWTRIG:ENABLE 0', 'DBG:GEST?', 'DBG:ALAR?', 'DBG:SWIPE D,3', 'SYST:IDN:EMUL 34401A', 'SYST:IDN:EMUL OFF',
    ':::', 'VOLT:RANG', 'BOGUS:CMD 1', 'CONF:VOLT 6;:READ?', 'A' * 300]


# (No 'noise': at 50 MS/s its comparator edges stop the emulator's clock.)
SOURCES = ['dmm open', 'dmm dcv:1.234', 'dmm dcv:-12.5', 'dmm dcv:0.0123', 'dmm dcv:230', 'dmm acv:1.0@50',
           'dmm acv:230@50', 'dmm acv:0.02@1000', 'dmm ohm:0.5', 'dmm ohm:100', 'dmm ohm:4700', 'dmm ohm:1000000',
           'dmm c:100e-9', 'dmm c:470e-6', 'dmm isrc:0.0123', 'dmm isrc:3',
           'scope sine,1000,1', 'scope square,50,3', 'scope square,9600,3,1.5',
           'scope sine,2000000,2', 'scope dc,1,0,2.5', 'scope triangle,100000,30', 'scope sine,1000,0.002']


def doc_commands():
    """[(header, the example arguments)] of docs/manual/scpi-reference.md's
    tables, DBG: ones not."""
    out = []
    for ln in open(os.path.join(ROOT, 'docs/manual/scpi-reference.md'), encoding='utf-8'):
        m = re.match(r'\| ((?:[^|\\]|\\.)*) \|((?:[^|\\]|\\.)*)', ln)
        for h in re.findall(r'`([*A-Z:\[][^`]*)`', m.group(1)) if m else []:
            if not h.startswith('DBG'):
                out.append((h, re.findall(r'[A-Z][A-Za-z0-9]*|-?[0-9][0-9.E-]*', ' '.join(re.findall(r'`([^`]*)`', m.group(2))))))
    return out


DOCS = doc_commands()


def doc_line():
    h, args = R.choice(DOCS)
    query = h.endswith('[?]') and R.random() < 0.3 or h.endswith('?')
    h = re.sub(r'\[\?\]$', '', h)
    h = re.sub(r'\[([^]]*)\]', lambda m: R.choice([m.group(1), '']), h).rstrip('?').lstrip(':')
    if R.random() < 0.7:
        h = re.sub('[a-z]', '', h)
    n = R.choice([0, 1, 1, 1, 1, 2, 3])
    a = ','.join(R.choice(args) if args and R.random() < 0.7 else R.choice(EDGE) for _ in range(n))
    return h + ('?' if query else '') + (' ' + a if a else '')


MENU = ['DBG:KEY 0'] * 3
SETTINGS = MENU + ['DBG:TAP 339,220']
TOUR = [  # the way to pages random taps seldom reach, then the monkey goes on there
    MENU + ['DBG:TAP 240,27'],  # Gallery
    MENU + ['DBG:TAP 240,297'],  # the combined view
    MENU + ['DBG:TAP 339,105'],  # Oscilloscope
    MENU + ['DBG:TAP 339,105', 'DBG:KEY 3'],
    MENU + ['DBG:TAP 140,220'],  # Signal
    MENU + ['DBG:TAP 140,105', 'DBG:KEY 3'],  # Multimeter, its MF page
    MENU + ['DBG:TAP 140,105', 'INR ON', 'INR:ARM'],
    MENU + ['DBG:TAP 140,105', 'LOG:STAT ON'],
    MENU + ['DBG:TAP 140,105', 'CONF:VOLT AUTO', 'DBG:TAP 116,259'],  # Wave
    MENU + ['DBG:TAP 339,105', 'DEC:PROT UART', 'DEC:MODE LOG'],
    MENU + ['DBG:TAP 339,105', 'DEC:PROT DALI', 'DEC:MODE BAND'],
    MENU + ['DBG:TAP 140,105', 'RES:OCOM ON', 'CONF:RES 600'],
    MENU + ['DBG:TAP 140,105', 'CONF:POW'],
] + [SETTINGS + ['DBG:TAP 60,%d' % (60 + 45 * k), 'DBG:TAP 400,%d' % (60 + 45 * r)] for k in range(6) for r in range(5)]
QUEUE = []


def next_input():
    if not QUEUE and R.random() < A.tour:
        QUEUE.extend(R.choice(TOUR))
    if QUEUE:
        return QUEUE.pop(0)
    return scpi_line() if R.random() < A.scpi else ui_input()


def scpi_line():
    if R.random() < 0.5:
        return doc_line()
    if R.random() < 0.4:
        h = R.choice(VALUED)
        v = R.choice(EDGE)
        q = R.random() < 0.15
        return h + ('? ' if q else ' ') + v if v else h + ('?' if q else '')
    return R.choice(PLAIN)


def ui_input():
    r = R.random()
    if r < 0.55:
        # Taps: anywhere, or near the edges and the bottom button row (most
        # buttons live there).
        if R.random() < 0.3:
            return 'DBG:TAP %d,%d' % (R.randrange(480), R.choice([R.randrange(40), R.randrange(240, 320)]))
        return 'DBG:TAP %d,%d' % (R.randrange(480), R.randrange(320))
    if r < 0.75:
        k = R.choice([0, 1, 1, 2, 2, 3, 3, 3])
        return 'DBG:KEY %d,%d' % (k, R.choice([0, 0, 0, 1200]))
    if r < 0.9:
        x0, y0 = R.randrange(480), R.randrange(320)
        return 'DBG:DRAG %d,%d,%d,%d,%d,%d' % (x0, y0, max(0, min(479, x0 + R.randint(-200, 200))),
                                               max(0, min(319, y0 + R.randint(-150, 150))), R.choice([100, 300, 600]),
                                               R.choice([0, 0, 500]))
    return 'DBG:SWIPE %s' % R.choice('LR')


# ---- the link ---------------------------------------------------------------

class Link:
    def __init__(self):
        self.d = self.t = None

    def connect(self, wait):
        t_end = time.time() + wait
        while time.time() < t_end:
            try:
                self.close()
                self.d = uc.Dev('1-0')
                self.d.s.settimeout(A.timeout)
                self.t = uc.Usbtmc(self.d)
                return True
            except Exception:
                time.sleep(2)
        return False

    def close(self):
        try:
            if self.d:
                self.d.close()
        except Exception:
            pass
        self.d = self.t = None

    def send(self, line):
        """Write one line; return the reply of a query (an exception when none
        comes within --timeout)."""
        self.t.write(line)
        if '?' in line.split(' ')[0] or re.search(r';:?[A-Z:]*\?', line):
            return self.t.read(maxlen=1 << 16, timeout=A.timeout).decode(errors='replace').strip()
        return ''

    def q(self, line):
        return self.send(line)


L = Link()


def log(msg):
    LOG.write(msg + '\n')
    LOG.flush()


def fail(what):
    print('FAIL %s (seed %d, step %d)' % (what, A.seed, step), flush=True)
    print('  last inputs (uptime ms, input):')
    for h in HIST[-A.tail:]:
        print('   ', h)
    log('FAIL ' + what)
    FAILS.append(what)
    if not A.keep_going:
        finish(1)


def screenshot(path):
    """The screen through DBG:LCD? (as firmware/tools/dm40dbg.py shot)."""
    try:
        from PIL import Image
    except ImportError:
        return
    img = Image.new('RGB', (480, 320))
    for y in range(0, 320, 4):
        n = 480 * 4 * 3 // 2
        L.t.write('DBG:LCD? 0,%d,480,4,%d' % (y, n + 1))
        r = L.t.read(maxlen=1 << 16, timeout=A.timeout)
        nd = int(r[1:2])
        ln = int(r[2:2 + nd])
        data = r[2 + nd:]
        while len(data) < ln:
            data += L.t.read(maxlen=1 << 16, timeout=A.timeout)
        b = b''.join(struct.pack('>H', v) for v in struct.unpack('<%dH' % (ln // 2), data[:ln])[1:])
        img.putdata([tuple(b[3 * i + k] & 0xFC for k in range(3)) for i in range(480 * 4)])
        if y == 0:
            full = Image.new('RGB', (480, 320))
        full.paste(img.crop((0, 0, 480, 4)), (0, y))
    full.save(path)
    print('  screenshot', path)


def boot_setup():
    L.q('DBG:IDLE 86400000')
    # The emulator's comparator trigger uses the default calibration and
    # misses; the software trigger is the model's path (emu/README.md).
    L.q('DBG:HWTRIG:ENABLE 0')


def fault_text():
    """The firmware's fault record (DBG:FAULT?), decoded with the ELF."""
    try:
        r = L.q('DBG:FAULT?')
        if not r.startswith('F1,'):
            return '  DBG:FAULT? ' + r
        return subprocess.run([sys.executable, os.path.join(ROOT, 'firmware/tools/fault.py'), A.app, r],
                              capture_output=True, text=True).stdout
    except Exception as e:
        return '  DBG:FAULT? failed (%s)' % type(e).__name__


def recover(why, line=None, last=0):
    """No reply: wait for a watchdog restart, reconnect, report. A query
    (`line`) that ended in an SCPI error has no reply by design, and READ? /
    MEAS? may wait longer than --timeout: not a failure when the uptime
    (`last` before) went on."""
    L.close()
    if not L.connect(90):
        fail('%s; no USB device after 90 s' % why)
        finish(1)
    up = int(L.q('DBG:PING?').split(',')[0])
    if line and up >= last:
        e = L.q('SYST:ERR?')
        if not e.startswith('0,') or re.search(r'READ|MEAS|FETC', line, re.I):
            log('note: no reply to %r, %s' % (line[:100], e))
            return up
    if last and last <= up < last + 20000:
        log('note: slow, %s, uptime %d -> %d' % (why, last, up))
        return up
    boot = L.q('DBG:BOOT?')
    fail('%s; back after a restart, uptime %d ms, boot %s\n%s' % (why, up, ','.join(boot.split(',')[:6]), fault_text()))
    boot_setup()
    return up


def fwdgt_count():
    try:
        with open(os.path.join(OUT, name + '-emu.log')) as f:
            return sum('fwdgt: timeout' in ln for ln in f)
    except OSError:
        return 0


# ---- the run ----------------------------------------------------------------

STACK = [0, 0]  # deepest stack use seen (DBG:BOOT? stack_used / stack_size), size


def stack_sample():
    f = bootinfo.fields(L.q('DBG:BOOT?'))
    if 'stack_size' in f:
        STACK[0] = max(STACK[0], f['stack_used'])
        STACK[1] = f['stack_size']


def stack_report():
    if not STACK[1]:
        return 'stack: no DBG:BOOT? stack fields'
    return 'stack: deepest use %d of %d bytes, %d never used' % (STACK[0], STACK[1], STACK[1] - STACK[0])


emu = None
step = 0
DISK = os.path.join(OUT, name + '-disk.bin')


def kill_emu():
    global emu
    if emu:
        try:
            os.killpg(emu.pid, 15)
        except OSError:
            pass
        emu.wait()
        emu = None


def finish(code):
    try:
        stack_sample()
    except Exception:
        pass
    kill_emu()
    ok = code == 0 and not FAILS
    if ok and os.path.exists(DISK):
        os.remove(DISK)  # kept after a failure: the screenshots / recordings on it
    print(stack_report())
    print('%s: %d inputs, seed %d, %d failure(s)' % ('PASS' if ok else 'FAIL', step, A.seed, len(FAILS)))
    sys.exit(code or (1 if FAILS else 0))


def main():
    global emu, step
    run_for = int(A.minutes * 60 + 600)
    args = [sys.executable, os.path.join(HERE, 'run.py'), 'fwrs', '--app', A.app, '--usbip', '0.01',
            '--usbip-port', str(A.port), '--uid', run.emu_uid(A.port).hex().upper(), '--name', name + '-emu',
            '--run-for', str(run_for)]
    if not A.no_mips:
        args.append('--fast')
    # The monkey takes screenshots and recordings: never on the shared
    # working copy of the disk.
    # No working copy yet (a fresh checkout): copy the MSC dump run.py
    # would copy, not let run.py create the shared one.
    src = A.disk or os.path.join(OUT, 'disk.bin')
    if not os.path.exists(src):
        src = run.DISK_SRC
    subprocess.run(['cp', src, DISK], check=True)
    args += ['--disk', DISK]
    # What is connected: another source every few seconds.
    with open(os.path.join(OUT, name + '-script.txt'), 'w') as f:
        t = 8.0
        while t < run_for:
            f.write('%.1f %s\n' % (t, R.choice(SOURCES)))
            t += R.uniform(2, 12)
    args += ['--script', os.path.join(OUT, name + '-script.txt')]
    emu = subprocess.Popen(args, cwd=ROOT, stdout=open(os.path.join(OUT, name + '-emu.out'), 'w'),
                           stderr=subprocess.STDOUT, start_new_session=True)
    if not L.connect(300):
        fail('no USB/IP device on port %d' % A.port)
        finish(1)
    boot_setup()
    last_up = int(L.q('DBG:PING?').split(',')[0])
    t_end = last_up + A.minutes * 60e3
    print('seed %d, port %d, uptime %d ms at the first input' % (A.seed, A.port, last_up), flush=True)
    wd = 0
    while True:
        step += 1
        if A.steps and step > A.steps:
            break
        if step % A.ping == 0:
            try:
                up = int(L.q('DBG:PING?').split(',')[0])
            except Exception as e:
                up = recover('no reply to DBG:PING? (%s)' % type(e).__name__, last=last_up)
            if up < last_up:
                fail('uptime went back %d -> %d ms: the firmware restarted\n%s' % (last_up, up, fault_text()))
                boot_setup()
            last_up = up
            n = fwdgt_count()
            if n > wd:
                fail('watchdog reset in the Renode log (%d)' % n)
                wd = n
            if up > t_end:
                break
            if step % (A.ping * 30) == 0:
                print('  step %d uptime %.0f s, %d failure(s)' % (step, up / 1e3, len(FAILS)), flush=True)
        if step % A.home == 0:
            home_check()
            continue
        line = next_input()
        HIST.append('%8d %s' % (last_up, line[:100]))
        log('%d %d %s' % (step, last_up, line[:200]))
        try:
            L.send(line)
        except Exception as e:
            last_up = recover('no reply to %r (%s)' % (line[:60], type(e).__name__), line, last_up)
        time.sleep(R.choice([0, 0.05, 0.2, 0.5]))
    finish(0)


def vwait(ms):
    """Wait `ms` of firmware uptime (the emulator's speed varies with the
    host's load; a held key from DBG:KEY n,1200 ends first)."""
    t0 = int(L.q('DBG:PING?').split(',')[0])
    while int(L.q('DBG:PING?').split(',')[0]) < t0 + ms:
        time.sleep(0.1)


def home_check():
    try:
        vwait(1500)
        for _ in range(4):
            v = L.q('DBG:VIEW?')
            if v.startswith('Main menu'):
                break
            L.q('DBG:KEY 0')
            vwait(800)
        else:
            v = L.q('DBG:VIEW?')
        HIST.append('%8s home: %s' % ('', v))
        log('%d home %s' % (step, v))
        if not v.startswith('Main menu'):
            try:
                screenshot(os.path.join(OUT, '%s-stuck-%d.png' % (name, step)))
            except Exception as e:
                print('  no screenshot (%s)' % type(e).__name__)
            fail('MENU x4 does not reach the main menu: DBG:VIEW? %s' % v)
            return
        for _ in range(3):  # (taps are ignored while a screenshot is taken)
            L.q('DBG:TAP 140,105')
            vwait(1500)
            v = L.q('DBG:VIEW?')
            if v.startswith('Multimeter'):
                break
        if not v.startswith('Multimeter'):
            fail('the Multimeter tile opens %s' % v)
        stack_sample()
        # The queue: drained only. Random SCPI fills it to its 8 entries
        # (scpi.rs ERRQ) between home checks, so neither the count nor an
        # overflow (-350) says anything.
        n = int(L.q('SYST:ERR:COUN?'))
        for _ in range(n + 1):
            if L.q('SYST:ERR?').startswith('0,'):
                break
    except Exception as e:
        recover('no reply in the home check (%s)' % type(e).__name__)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        finish(1)
    finally:
        kill_emu()  # any other exception: no emulator left running
