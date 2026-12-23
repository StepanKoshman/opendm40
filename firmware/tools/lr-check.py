#!/usr/bin/env python3
"""Lost return addresses in an image: exit 1 if a function calls another one
(bl / blx) and then returns through lr, or leaves by a tail jump to an
outlined function, without having saved lr before the call. Such a function
"returns" into itself or into its caller's caller.

  tools/lr-check.py ELF     (build.sh runs it on every build; llvm-objdump
                             from $DM40_LLVMBIN, else from the PATH)

LLVM's machine outliner has had this fault on Thumb more than once. Seen here
on 2026-12-23 with `-machine-outliner-reruns` (rustc 1.97): one outlined
function of 3316, and the multimeter page hung; nothing else in the build
said so. Linear, not path-sensitive: a save anywhere before the call counts.
"""
import os
import re
import subprocess
import sys

SAVE = re.compile(r'(push|stmdb|str(\.w|d(\.w)?)?)\b.*\blr\b|mov\s+r\d+, lr')
CALL = re.compile(r'blx?\s')
LEAVE = re.compile(r'bx\s+lr|b(\.w)?\s.*OUTLINED')


def functions(text):
    name, body = None, []
    for l in text.splitlines():
        m = re.match(r'[0-9a-f]+ <(.*)>:', l)
        if m:
            if name:
                yield name, body
            name, body = m[1], []
            continue
        m = re.match(r'\s*[0-9a-f]+:\s+(.*)', l)
        if m:
            body.append(re.sub(r'\s+', ' ', m[1]))
    if name:
        yield name, body


def lost(body):
    called = False
    for l in body:
        if SAVE.match(l):
            return None
        if CALL.match(l):
            called = True
        elif called and LEAVE.match(l):
            return l
    return None


# The fault as seen, and the three shapes that are fine.
SELF = '''
00000010 <bad>:
 10: bl 0x40 <f> @ imm = #0x2c
 14: b.w 0x50 <OUTLINED_FUNCTION_2_38> @ imm = #0x38
00000020 <saved>:
 20: push {r7, lr}
 22: bl 0x40 <f>
 26: pop.w {r7, lr}
 2a: b.w 0x50 <OUTLINED_FUNCTION_1>
00000030 <leaf>:
 30: movs r0, #0x1
 32: bx lr
00000040 <kept>:
 40: mov r5, lr
 42: bl 0x30 <leaf>
 46: mov lr, r5
 48: bx lr
'''


def main():
    assert [n for n, b in functions(SELF) if lost(b)] == ['bad']
    tool = os.path.join(os.environ['DM40_LLVMBIN'], 'llvm-objdump') if os.environ.get('DM40_LLVMBIN') else 'llvm-objdump'
    text = subprocess.run([tool, '-d', '--no-show-raw-insn', sys.argv[1]], capture_output=True, text=True, check=True).stdout
    n, bad = 0, []
    for name, body in functions(text):
        n += 1
        l = lost(body)
        if l:
            bad.append((name, l))
    if n < 1000:
        sys.exit('lr-check: %d functions in %s: not an image?' % (n, sys.argv[1]))
    for name, l in bad:
        print('lr-check: %s loses its return address (a call, no save of lr, then "%s")' % (name, l), file=sys.stderr)
    if bad:
        sys.exit(1)
    print('lr-check: %d functions, no lost return address' % n)


if __name__ == '__main__':
    main()
