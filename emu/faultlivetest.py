#!/usr/bin/env python3
"""Faults on purpose in the running firmware (src/fault.rs, src/guard.rs):
DBG:FAULT TEST (a panic), HANG (an endless loop: the hang timer, ~10 s),
NULL (a null pointer: the MPU) and STACK (endless recursion: the guard above
.bss; Renode's CPU locks up on the exception frame it cannot push, so the
watchdog resets and there is no new record). The third waits for the
watchdog: three in a row.

  emu/faultlivetest.py --app firmware/target/native/thumbv7em-none-eabihf/release/opendm40

After each: the meter answers over USB again, DBG:BOOT? has the reason and
the crash count, DBG:FAULT? names the function. Exit status 0 = PASS.
"""
import argparse
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
OUT = os.path.join(HERE, 'out')
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--app', required=True, help='opendm40 native ELF')
ap.add_argument('--only', help='comma-separated: TEST,HANG,NULL,STACK')
A = ap.parse_args()
sys.path.insert(0, HERE)
import run  # noqa: E402
PORT = run.free_port()
os.environ['USBIP_PORT'] = str(PORT)
import usbip_client as uc  # noqa: E402

name = 'faultlive-%d' % PORT
disk = os.path.join(OUT, name + '-disk.bin')
subprocess.run(['cp', run.DISK_SRC, disk], check=True)
emu = subprocess.Popen([sys.executable, os.path.join(HERE, 'run.py'), 'fwrs', '--app', A.app, '--usbip', '0.01',
                        '--usbip-port', str(PORT), '--uid', run.emu_uid(PORT).hex().upper(), '--name', name,
                        '--run-for', '900', '--fast', '--disk', disk], cwd=ROOT,
                       stdout=open(os.path.join(OUT, name + '.out'), 'w'), stderr=subprocess.STDOUT,
                       start_new_session=True)
bad = 0
d = t = None


def connect(wait):
    global d, t
    end = time.time() + wait
    while time.time() < end:
        try:
            if d:
                d.close()
        except Exception:
            pass
        d = None
        try:
            d = uc.Dev('1-0')
            d.s.settimeout(10)
            t = uc.Usbtmc(d)
            return q('DBG:PING?')
        except Exception:
            time.sleep(1)
    return None


def q(line):
    t.write(line)
    return t.read(maxlen=1 << 14, timeout=10).decode(errors='replace').strip()


def check(what, ok):
    global bad
    bad += not ok
    print(('ok   ' if ok else 'FAIL ') + what, flush=True)


def crash(kind, reasons, count):
    try:
        t.write('DBG:FAULT ' + kind)
    except Exception:
        pass
    t0 = time.time()
    time.sleep(1)
    up = connect(240)
    if up is None:
        check('%s: back on USB' % kind, False)
        return
    b = q('DBG:BOOT?').split(',')
    r = q('DBG:FAULT?')
    print('  %s: back after %.0f s (wall), uptime %s ms' % (kind, time.time() - t0, up.split(',')[0]))
    check('%s: reason %s in %s, crash word %s' % (kind, b[2], reasons, b[12]),
          int(b[2], 16) in reasons and int(b[12], 16) == 0x43520000 + count)
    if int(b[2], 16) == 3:
        return
    txt = subprocess.run([sys.executable, os.path.join(ROOT, 'firmware/tools/fault.py'), A.app, r],
                         capture_output=True, text=True).stdout
    print('    ' + txt.replace('\n', '\n    ').rstrip())
    check('%s: the record names fault::test' % kind, 'fault::test' in txt)


try:
    check('starts', connect(120) is not None)
    CASES = [('TEST', (7,)), ('HANG', (8,)), ('NULL', (7,)), ('STACK', (3, 7))]
    n = 0
    for kind, reasons in CASES:
        if A.only and kind not in A.only.split(','):
            continue
        n += 1
        crash(kind, reasons, n)
    check('a measurement after all that: %s' % q('READ?'), True)
finally:
    try:
        os.killpg(emu.pid, 15)
    except OSError:
        pass
    emu.wait()
print('PASS' if not bad else 'FAIL')
sys.exit(1 if bad else 0)
