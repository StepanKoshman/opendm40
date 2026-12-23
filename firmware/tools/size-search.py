#!/usr/bin/env python3
"""Which functions make the image smaller when the compiler may not inline
them? LLVM decides call by call with a rough price; this builds the image and
looks. The answers are the `#[inline(never)] // size` marks in src/ (2026-12-23:
193 functions, 13 KB; the f32 operations of src/num.rs another 3 KB).

  tools/size-search.py [--batches 12] [--max 300] [--single] [--skip REGEX]

Needs pyelftools (pip). Each trial is a full build of a copy of the tree in
/tmp/size-search (~40 s, two at a time); the working tree is not touched.

  1. Builds the tree and reads its DWARF: every inlined function, how often
     and how many bytes. Candidates: inlined twice or more (--single: once,
     120 bytes or more; those are merged into a big caller).
  2. Splits them into batches; each batch builds with its functions marked
     noinline (LLVM's -forceattrs-csv-path) and the size change of every
     caller is shared out among the batch's functions in it.
  3. Builds all winners (saved more than 20 bytes) together and prints them
     with their file and line, and the free space before and after.

Then, by hand:
  - Leave out what a loop over samples or pixels calls (emu/pcprof.py), and
    the AD2 stream interrupt's functions (--skip has both by default).
  - A function that was inlined into region B but lives in a `.cold` module
    moves to region C with its mark: code of a main-loop pass must not
    (docs/native-boot.md "The slow flash bank while an AD2 stream runs").
    The list shows the region; pin it to B with a link_section of its own
    (`.text.<name>`) or leave it inlined. The other way round, a function only
    region C calls goes to `.text.tcor_cold`.
  - Run the emulator (every page), not only the build.
"""
import argparse
import collections
import json
import os
import re
import subprocess
import sys
import threading

from elftools.elf.elffile import ELFFile
from elftools.dwarf.ranges import RangeEntry

FW = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ROOT = os.path.dirname(FW)
W = '/tmp/size-search'
SKIP = (r'logger3isr|6pack10|9scope_dpo|compiler_builtins|7opendm403lcd|5Glyph|8trigsoft|3arm|4mmio|5fault|5guard'
        r'|6hy3131|7fastenc|4boot|6native|3wdt')
ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument('--batches', type=int, default=12)
ap.add_argument('--max', type=int, default=300)
ap.add_argument('--single', action='store_true')
ap.add_argument('--skip', default=SKIP)
A = ap.parse_args()


def build(slot, name, marks):
    """The image of the tree with `marks` (linkage names) noinline: (elf, free bytes) or None."""
    d = os.path.join(W, slot)
    if not os.path.isdir(d + '/r'):
        os.makedirs(d + '/r')
        subprocess.run('tar cf - --exclude=.git --exclude=target --exclude=toolchain --exclude="*.png" . | tar xf - -C %s/r' % d,
                       shell=True, cwd=ROOT, check=True, stderr=subprocess.DEVNULL)
        os.path.isdir(ROOT + '/toolchain') and os.symlink(ROOT + '/toolchain', d + '/r/toolchain')
        # The floors must not stop a trial.
        p = d + '/r/firmware/link-native.x'
        s = open(p).read()
        s = s.replace('__b_end >= 6K,', '__b_end >= 0,').replace('__image_end >= 2560,', '__image_end >= 0,')
        open(p, 'w').write(s)
        p = d + '/r/firmware/build.sh'
        s = open(p).read()
        open(p, 'w').write(re.sub(r'--check \d+', '--check 4096', s))
    with open(d + '/force.csv', 'w') as f:
        f.write(''.join('%s,noinline\n' % m for m in sorted(marks)))
    os.utime(d + '/r/firmware/src/main.rs')
    env = dict(os.environ, DM40_VERSION_SUFFIX='-pr0.0000000', DM40_TDIR=d + '/t', DM40_OUT=d + '/o.bin',
               DM40_RUSTFLAGS='-Cllvm-args=-forceattrs-csv-path=%s/force.csv' % d)
    r = subprocess.run(['./build.sh'], cwd=d + '/r/firmware', env=env, capture_output=True, text=True)
    out = r.stdout + r.stderr
    if r.returncode:
        print('%s: no image: %s' % (name, (re.search(r'(error.{0,100})', out) or [0, out[-200:]])[1]))
        return None
    e = '%s/%s.elf' % (W, name)
    subprocess.run(['cp', d + '/t/thumbv7em-none-eabihf/release/opendm40', e], check=True)
    free = [int(re.search(p, out)[1]) for p in (r'region B free +=\s+(-?\d+)', r'region C free +=\s+(-?\d+)', r'region D\) = (\d+)')]
    print('%-10s B free %6d  C free %6d  overlay %6d' % ((name,) + tuple(free)), flush=True)
    return e, free[0] + free[1] - free[2]


def symbols(elf):
    size, at = collections.Counter(), {}
    for l in subprocess.run(['llvm-nm', '-S', elf], capture_output=True, text=True, check=True).stdout.splitlines():
        p = l.split()
        if len(p) == 4 and p[0].startswith('08'):
            size[p[3]] += int(p[1], 16)
            at[p[3]] = int(p[0], 16)
    return size, at


def inlined(elf):
    """{callee: [times, bytes, {top-level caller: times}]} and {function: 'file:line'}"""
    dw = ELFFile(open(elf, 'rb')).get_dwarf_info()
    rl = dw.range_lists()
    names, calls, decl = {}, {}, {}

    def ref(cu, at):
        v = at.value + (0 if at.form == 'DW_FORM_ref_addr' else cu.cu_offset)
        c = cu if cu.cu_die_offset <= v < cu.cu_offset + cu.size else dw.get_CU_containing(v)
        return c, c.get_DIE_from_refaddr(v)

    def lname(cu, die, depth=0):
        k = die.offset
        if k not in names:
            a, n = die.attributes, None
            if 'DW_AT_linkage_name' in a:
                n = a['DW_AT_linkage_name'].value.decode()
            else:
                for t in ('DW_AT_abstract_origin', 'DW_AT_specification'):
                    if t in a and depth < 5:
                        n = lname(*ref(cu, a[t]), depth + 1)
                        break
            names[k] = n
        return names[k]

    def size(cu, a):
        if 'DW_AT_ranges' in a:
            r = rl.get_range_list_at_offset(a['DW_AT_ranges'].value, cu=cu)
            return sum(x.end_offset - x.begin_offset for x in r if isinstance(x, RangeEntry))
        if 'DW_AT_high_pc' in a and 'DW_AT_low_pc' in a:
            h = a['DW_AT_high_pc']
            return h.value if h.form.startswith('DW_FORM_data') else h.value - a['DW_AT_low_pc'].value
        return 0

    def walk(cu, die, top, files):
        for ch in die.iter_children():
            t, a = top, ch.attributes
            if ch.tag == 'DW_TAG_subprogram':
                if 'DW_AT_linkage_name' in a and 'DW_AT_decl_line' in a:
                    decl[a['DW_AT_linkage_name'].value.decode()] = '%s:%d' % (files[a['DW_AT_decl_file'].value], a['DW_AT_decl_line'].value)
                if 'DW_AT_low_pc' in a or 'DW_AT_ranges' in a:
                    t = lname(cu, ch)
            elif ch.tag == 'DW_TAG_inlined_subroutine' and top:
                n, s = lname(cu, ch), size(cu, a)
                if n and s:
                    c = calls.setdefault(n, [0, 0, collections.Counter()])
                    c[0] += 1
                    c[1] += s
                    c[2][top] += 1
            if ch.has_children:
                walk(cu, ch, t, files)

    sys.setrecursionlimit(10000)
    for cu in dw.iter_CUs():
        h = dw.line_program_for_CU(cu).header
        d = h['include_directory']
        if h.version < 5:  # both tables count from 1; directory 0 = the unit's own
            d = [b''] + d
        f = [os.path.join(d[x.dir_index].decode(), x.name.decode()) for x in h['file_entry']]
        walk(cu, cu.get_top_DIE(), None, f if h.version >= 5 else [''] + f)
    return calls, decl


subprocess.run(['rm', '-rf', W + '/a/r', W + '/b/r'])
base = build('a', 'base', [])
assert base, 'the tree does not build'
size0, _ = symbols(base[0])
calls, decl = inlined(base[0])
skip = re.compile(A.skip)
cand = []
for n, (k, b, _) in calls.items():
    if skip.search(n) or (b < 120 if A.single else False) or (k != 1 if A.single else k < 2):
        continue
    cand.append((b if A.single else (k - 1) * b / k - 10 * k, n))
cand = [n for _, n in sorted(cand, reverse=True)[:A.max]]
batches = [cand[i::A.batches] for i in range(A.batches)]
print('%d candidates' % len(cand))
gain = {}


def trials(slot, ids):
    for i in ids:
        r = build(slot, 'batch%d' % i, batches[i])
        if not r:
            continue
        size, _ = symbols(r[0])
        share = collections.Counter()  # caller -> inlined bytes of this batch in it
        for n in batches[i]:
            for c, k in calls[n][2].items():
                share[c] += k * calls[n][1] / calls[n][0]
        for n in batches[i]:
            d = size[n] - size0[n]
            for c, k in calls[n][2].items():
                if c in size and c in size0 and share[c]:
                    d += (size[c] - size0[c]) * k * calls[n][1] / calls[n][0] / share[c]
            gain[n] = -d


T = [threading.Thread(target=trials, args=(s, range(i, A.batches, 2))) for i, s in enumerate('ab')]
[t.start() for t in T]
[t.join() for t in T]
won = [n for n, g in gain.items() if g > 20]
r = build('a', 'all', won)
if not r:
    sys.exit(1)
_, at = symbols(r[0])
plain = subprocess.run(['llvm-nm', '-C', r[0]], capture_output=True, text=True).stdout
plain = {int(l.split(None, 2)[0], 16): l.split(None, 2)[2] for l in plain.splitlines() if len(l.split(None, 2)) == 3 and ' $' not in l}
print('\n%d winners: %d bytes free against %d\n saved region' % (len(won), r[1], base[1]))
for n in sorted(won, key=lambda n: -gain[n]):
    x = at.get(n, 0)
    reg = '-' if not x else 'A' if x < 0x08008000 else 'B' if x < 0x08080000 else 'C' if x < 0x080A0000 else 'D'
    print('%6d %s %-26s %s' % (gain[n], reg, decl.get(n, '?'), plain.get(x, n)[:110]))
json.dump({n: gain[n] for n in won}, open(W + '/winners.json', 'w'))
