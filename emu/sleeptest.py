#!/usr/bin/env python3
"""The core's idle sleep (firmware/src/idle.rs) in the emulator, whose cycle
counter stops in WFI (peripherals/DWT.cs): how much of the time the core
sleeps on a page, and that the firmware's clock (CYCCNT) stays right.

  emu/sleeptest.py --app firmware/target/native/thumbv7em-none-eabihf/release/opendm40

Exit status 0 = PASS.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--app', required=True, help='opendm40 native ELF')
A = ap.parse_args()
sys.path.insert(0, HERE)
import run  # noqa: E402

# (what, script events, from, to (virtual s), share asleep: min, max, a core whose CYCCNT stops)
CASES = [
    ('multimeter page', [], 6, 9, 0.8, 1, True),
    ('multimeter page, CYCCNT runs on in sleep', [], 6, 9, 0.8, 1, False),
    ('settings page', ['4 key menu', '5 tap 60 230'], 7, 9, 0.8, 1, True),
    ('scope page: awake', ['4.2 key menu', '5.2 tap 339 105'], 8, 9, 0, 0.001, True),
    ('back from the scope', ['4.2 key menu', '5.2 tap 339 105', '8 key menu', '9 tap 100 105'], 12, 15, 0.8, 1, True),
]
bad = 0
for what, events, t0, t1, lo, hi, stops in CASES:
    name = 'sleeptest-%d' % os.getpid()
    script = os.path.join(run.OUT, name + '.txt')
    open(script, 'w').write('\n'.join(events) + '\n')
    disk = os.path.join(run.OUT, name + '.disk.bin')
    shutil.copy(run.DISK_SRC, disk)
    shot = os.path.join(run.OUT, name + '.png')
    subprocess.run([sys.executable, os.path.join(HERE, 'run.py'), 'fwrs', '--app', A.app, '--dry', '--name', name,
                    '--script', script, '--run-for', str(t0), '--shot', shot, '--disk', disk],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # --dry exits with the script's path
    resc = os.path.join(run.OUT, name + '.resc')
    s = open(resc).read().rstrip()
    assert s.endswith('quit')
    ask = 'sysbus.dwt Slept\nsysbus.dwt Sleeps\nsysbus.dwt Drift\n'
    s = s[:-4] + ask + 'emulation RunFor "%.3f"\n' % (t1 - t0) + ask + 'quit\n'
    if not stops:
        s = re.sub(r'^(start|emulation RunFor)', r'sysbus.dwt SleepStops false\n\1', s, count=1, flags=re.M)
    open(resc, 'w').write(s)
    p = subprocess.Popen([run.RENODE, '--console', '--disable-xwt', '--hide-log', '-e', 'i @' + resc, '-e', 'quit'],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    out = p.stdout.read()
    p.wait()
    os.remove(disk)
    v = [int(x, 16) if x.startswith('0x') else float(x) for x in re.findall(r'^(0x[0-9A-F]{8}|-?[0-9.]+(?:E-?\d+)?)\s*$', out, re.M)][-6:]
    if len(v) < 6:
        print('FAIL %s: no answer: %s' % (what, out[-400:]))
        bad += 1
        continue
    share = (v[3] - v[0]) / (t1 - t0)
    drift = v[5] - (1 << 32) if v[5] >= 1 << 31 else v[5]
    ok = lo <= share <= hi and abs(drift) < 400
    bad += not ok
    print('%s %-42s asleep %5.1f %%, %5.0f sleeps / s, the clock %+d cycles off' % (
        'ok  ' if ok else 'FAIL', what, 100 * share, (v[4] - v[1]) / (t1 - t0), drift), flush=True)
print('FAIL' if bad else 'PASS')
sys.exit(bad > 0)
