#!/usr/bin/env python3
"""Where the CPU time goes on a page: PC samples of the running image by
function (self time) and by group, in the emulator.

  emu/pcprof.py --app ELF [--samples 1500] [--at 6] [--scope SPEC] [--dmm SPEC] [event ...]

event: a run.py script line, e.g. '3 tap 339 105'. Sampling starts at --at
(virtual s), one sample every 0.3..1.1 ms (random). The model has no flash or
bus wait states: shares, not times. llvm-nm in PATH.
"""
import argparse
import bisect
import collections
import os
import random
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--app', required=True)
ap.add_argument('--samples', type=int, default=1500)
ap.add_argument('--at', type=float, default=6)
ap.add_argument('--scope', default='square,1000,3')
ap.add_argument('--dmm', default='dcv:1.234')
ap.add_argument('--top', type=int, default=28)
ap.add_argument('events', nargs='*')
A = ap.parse_args()
sys.path.insert(0, HERE)
import run  # noqa: E402

name = 'pcprof-%d' % os.getpid()
script = os.path.join(run.OUT, name + '.txt')
with open(script, 'w') as f:
    f.write('\n'.join(A.events) + '\n')
subprocess.run(  # --dry: exits with the script's path
    [sys.executable, os.path.join(HERE, 'run.py'), 'fwrs', '--app', A.app, '--dry', '--name', name, '--scope', A.scope,
     '--dmm', A.dmm, '--script', script, '--run-for', str(A.at), '--shot', os.path.join(run.OUT, name + '.png'),
     '--disk', run.DISK_SRC], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
resc = os.path.join(run.OUT, name + '.resc')
s = open(resc).read()
assert s.rstrip().endswith('quit')
s = s.rstrip()[:-4]
R = random.Random(1)
s += ''.join('emulation RunFor "%.6f"\ncpu PC\n' % R.uniform(0.0003, 0.0011) for _ in range(A.samples)) + 'quit\n'
open(resc, 'w').write(s)
out = subprocess.run([run.RENODE, '--console', '--disable-xwt', '--hide-log', '-e', 'i @' + resc, '-e', 'quit'],
                     stdin=subprocess.PIPE, capture_output=True, text=True).stdout
pcs = [int(x, 16) for x in re.findall(r'^0x([0-9A-Fa-f]{6,10})\s*$', out, re.M)]
nm = subprocess.run(['llvm-nm', '-C', A.app], capture_output=True, text=True).stdout
syms = sorted((int(p[0], 16) & ~1, p[2]) for p in (l.split(None, 2) for l in nm.splitlines()) if len(p) == 3 and p[1] in 'tT')
at = [a for a, _ in syms]
c = collections.Counter(syms[bisect.bisect_right(at, p) - 1][1] if p >= at[0] else hex(p) for p in pcs)
print('%d samples from %.1f s; screenshot %s' % (len(pcs), A.at, os.path.relpath(os.path.join(run.OUT, name + '.png'))))
for f, k in c.most_common(A.top):
    print('%5.1f %%  %s' % (100 * k / max(1, len(pcs)), f[:150]))
g = collections.Counter()
for f, k in c.items():
    g['soft double' if re.search(r'aeabi_[df]|__(add|sub|mul|div|float|fix|cmp|extend|trunc)\w*[ds]f|compiler_builtins::float', f)
      else 'memcpy/memset' if re.search(r'mem(cpy|set|move|clr)', f) else 'rest'] += k
print('  '.join('%s %.1f %%' % (n, 100 * k / max(1, len(pcs))) for n, k in g.most_common()))
for x in ('.txt', '.resc'):
    os.remove(os.path.join(run.OUT, name + x))
